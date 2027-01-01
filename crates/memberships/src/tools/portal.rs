// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};

use madops_base::context::{ChangeLine, Ctx, NestedCallOptions, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::json::same_value;
use madops_base::kit::portal_parts::PORTAL_PARTS_READ;
use madops_base::record::country::place_language;
use madops_base::record::kinds::standard_values;
use madops_base::record::{self, EXAMPLE_ID, PRINCIPALS, Place, db_of, invalid, json_object, may_do, not_found, one, place_of, record_tool, refuse_new_hidden_calendars, rows, text};
use madops_base::shared::{js, words};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, PublicToken, RoleAction, Tool, UndoBy, UndoRule, VisitorEntry, handler};
use madops_base::z;
use madops_base::z::Schema;
use serde_json::{Map, Value, json};

use super::catalogue::used_up;
use super::common::{ID, MEMBER, browser_time_zone, instant, require_contacts};
use super::covers::cover_out;
use crate::access::{EntitlementFilter, Opened, entitlements_of, member_here, opened_for, opens};
use crate::community::{community_data, in_group, join_question_out, join_questions};
use crate::courses::{course_data, lesson_states, outline_of, progress_of};
use crate::members::{MemberRow, MemberWrite, is_member, live_member, log_member, member_name, member_row, put_member};
use crate::pages::{PAGE_LINK, page_holders, published_page_link};
use crate::portal::{PARTS, PORTAL_TOKEN, PORTAL_URL_CALLS, Portal, check_closing, domain_verified, log_portal, part_on, portal_action, portal_by_slug, portal_of_place, portal_url, settings_schema, write_portal};
use crate::store::{Find, ListOptions, MEMBERSHIPS, ObjectRow, config_copy, find_object, get_object, list_objects, member_data};
use crate::util::{at, iso, iso_value, parsed, spread, unique};
use crate::store::permission;

fn parts_schema() -> Schema {
    z::object(PARTS.iter().map(|p| (*p, z::boolean())))
}

fn email_schema() -> Schema {
    z::object([("subject", z::string()), ("body", z::string())])
}

fn portal_out_schema() -> Schema {
    z::object([
        ("portalId", ID.clone()),
        ("slug", z::string()),
        ("url", z::string().nullable()),
        ("enabled", z::boolean()),
        ("published", z::boolean()),
        ("publishedAt", instant().nullable()),
        ("name", z::string().nullable()),
        ("parts", parts_schema()),
        ("emails", z::object([("invite", email_schema()), ("signIn", email_schema())])),
        ("domain", z::string().nullable()),
        ("membersMayCancel", z::boolean()),
        ("uploads", z::object([("folderId", ID.clone().nullable()), ("limitMb", z::number().int())])),
        ("calendarIds", z::array(ID.clone())),
        ("assistantAgentId", ID.clone().nullable()),
        ("assistantWidgetKey", z::string().nullable()),
        ("homePageId", ID.clone().nullable()),
        ("version", z::number().int()),
    ])
}

pub async fn portal_out(ctx: &Ctx, p: &Portal) -> Result<Value, Error> {
    let s = &p.settings;
    Ok(json!({
        "portalId": p.id,
        "slug": p.slug,
        "url": portal_url(ctx, p).await?,
        "enabled": s["enabled"],
        "published": p.published,
        "publishedAt": iso_value(p.published_at),
        "name": s["name"],
        "parts": s["parts"],
        "emails": s["emails"],
        "domain": s["domain"],
        "membersMayCancel": s["membersMayCancel"],
        "uploads": s["uploads"],
        "calendarIds": s["calendarIds"],
        "assistantAgentId": s["assistantAgentId"],
        "assistantWidgetKey": assistant_key(p),
        "homePageId": s["homePageId"],
        "version": p.version,
    }))
}

pub fn assistant_key(p: &Portal) -> Value {
    if p.setting("assistantAgentId").is_null() { Value::Null } else { p.setting("assistantWidgetKey").clone() }
}

static HOSTNAME: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"^([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]{2,63}$").unwrap_or_else(|e| panic!("{e}")));

fn hostname(text: &str) -> bool {
    let units = text.encode_utf16().count();
    (1..=253).contains(&units) && !text.contains('\n') && HOSTNAME.is_match(text)
}

fn home_schema() -> Schema {
    let home_item = || z::object([("id", ID.clone()), ("name", z::string())]);
    z::object([
        ("portal", z::object([("id", ID.clone()), ("name", z::string()), ("url", z::string().nullable())])),
        ("member", z::object([("contactId", ID.clone()), ("name", z::string().nullable())])),
        ("parts", z::array(z::enumeration(&PARTS))),
        (
            "courses",
            z::array(z::object([
                ("id", ID.clone()),
                ("name", z::string()),
                ("description", z::string()),
                ("coverUrl", cover_out()),
                ("lessons", z::number().int()),
                ("completed", z::number().int()),
                ("nextLessonId", ID.clone().nullable()),
            ])),
        ),
        ("communities", z::array(home_item().extend([("coverUrl", cover_out())]))),
        (
            "groupsToJoin",
            z::array(home_item().extend([
                ("description", z::string()),
                ("coverUrl", cover_out()),
                ("joinPolicy", z::enumeration(&["invite", "request", "open"])),
                ("joinsAtOnce", z::boolean()),
                ("questions", z::array(z::string())),
                ("fields", z::array(join_question_out())),
                ("requested", z::boolean()),
            ])),
        ),
        ("pages", z::array(home_item())),
        ("events", z::array(z::object([("id", ID.clone()), ("name", z::string()), ("startsAt", instant().nullable())]))),
        ("offers", z::array(home_item())),
        ("paused", z::array(home_item().extend([("until", z::string().nullable())])).describe("Offers of theirs that are closed while the subscription that pays for each is paused: until when, if a day is planned.")),
        ("assistant", z::object([("widgetKey", z::string())]).nullable()),
        ("homePage", z::object([("id", ID.clone()), ("name", z::string()), ("url", z::string()), ("expiresAt", instant())]).nullable()),
        ("booking", z::boolean().describe("Whether the business shows a Calendar here to book on.")),
        ("readOnly", z::boolean()),
    ])
}

async fn group_rows_of(db: &Db, place: &Place, contact_id: &str) -> Result<BTreeMap<String, String>, Error> {
    let joined = rows(
        db,
        "SELECT community_id, status FROM membership_group_members WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(contact_id)],
    )
    .await?;
    Ok(joined.iter().map(|j| (j.string("community_id"), j.string("status"))).collect())
}

pub async fn communities_for(db: &Db, place: &Place, contact_id: &str, opened: &Opened) -> Result<Vec<ObjectRow>, Error> {
    let all = list_objects(db, place, "community", ListOptions::default()).await?;
    let row = group_rows_of(db, place, contact_id).await?;
    Ok(all.into_iter().filter(|c| in_group(row.get(&c.id).map(String::as_str), opened, &c.id)).collect())
}

async fn groups_to_join_for(db: &Db, place: &Place, contact_id: &str, opened: &Opened) -> Result<Vec<Value>, Error> {
    let all = list_objects(db, place, "community", ListOptions::default()).await?;
    let row = group_rows_of(db, place, contact_id).await?;
    let mut out = Vec::new();
    for c in &all {
        let mine = row.get(&c.id).map(String::as_str);
        if in_group(mine, opened, &c.id) || mine == Some("banned") {
            continue;
        }
        let d = community_data(c);
        let requested = mine == Some("requested");
        if !(madops_base::js::truthy(&d["listed"]) || opens(opened, "community", &c.id) || requested) {
            continue;
        }
        let fields = join_questions(d.get("questions"));
        let policy = d["joinPolicy"].clone();
        out.push(json!({
            "id": c.id,
            "name": c.name,
            "description": d["description"],
            "coverUrl": d["coverUrl"],
            "joinPolicy": policy,
            "joinsAtOnce": policy == "open" || opens(opened, "community", &c.id),
            "questions": fields.iter().map(|q| q["label"].clone()).collect::<Vec<_>>(),
            "fields": fields,
            "requested": requested,
        }));
    }
    Ok(out)
}

pub async fn home_of(ctx: &Ctx, db: &Db, place: &Place, portal: &Portal, contact_id: &str, read_only: bool) -> Result<Value, Error> {
    let at_ms = ctx.now();
    let opened = opened_for(db, place, contact_id, at_ms).await?;
    let parts: Vec<&str> = PARTS.iter().copied().filter(|p| madops_base::js::truthy(&portal.setting("parts")[*p])).collect();
    let courses: Vec<ObjectRow> = if parts.contains(&"courses") {
        list_objects(db, place, "course", ListOptions::status("published")).await?.into_iter().filter(|c| opens(&opened, "course", &c.id)).collect()
    } else {
        Vec::new()
    };
    let progress = progress_of(db, place, contact_id, &courses.iter().map(|c| c.id.clone()).collect::<Vec<_>>()).await?;
    let mut home_courses = Vec::new();
    for course in &courses {
        let outline = outline_of(db, place, course.clone()).await?;
        let states = lesson_states(&outline, &progress, at_ms, opened.since.get(&course.id).copied());
        let completed = outline.lessons.iter().filter(|l| progress.completed.contains_key(&l.id)).count();
        let next = outline.lessons.iter().find(|l| !progress.completed.contains_key(&l.id) && states.get(&l.id).is_some_and(|s| s.open));
        home_courses.push(json!({
            "id": course.id,
            "name": course.name,
            "description": course_data(course)["description"],
            "coverUrl": course_data(course)["coverUrl"],
            "lessons": outline.lessons.len(),
            "completed": completed,
            "nextLessonId": next.map(|l| l.id.clone()),
        }));
    }
    let communities = if parts.contains(&"communities") { communities_for(db, place, contact_id, &opened).await? } else { Vec::new() };
    let groups_to_join = if parts.contains(&"communities") { groups_to_join_for(db, place, contact_id, &opened).await? } else { Vec::new() };
    let pages: Vec<ObjectRow> = if parts.contains(&"pages") {
        list_objects(db, place, "page", ListOptions::status("published")).await?.into_iter().filter(|p| opens(&opened, "page", &p.id)).collect()
    } else {
        Vec::new()
    };
    let events: Vec<ObjectRow> = if parts.contains(&"events") {
        list_objects(db, place, "event", ListOptions::status("scheduled"))
            .await?
            .into_iter()
            .filter(|e| {
                let community = e.data.get("communityId").filter(|v| !v.is_null());
                let offer = e.data.get("offerId").filter(|v| !v.is_null());
                opens(&opened, "event", &e.id)
                    || community.is_some_and(|id| communities.iter().any(|c| Some(c.id.as_str()) == id.as_str()))
                    || offer.is_some_and(|id| id.as_str().is_some_and(|id| opened.offers.contains(id)))
            })
            .collect()
    } else {
        Vec::new()
    };
    let held: Vec<String> = opened.offers.iter().chain(opened.paused.keys()).cloned().collect();
    let (offers, closed): (Vec<_>, Vec<_>) = if held.is_empty() { (Vec::new(), Vec::new()) } else { list_objects(db, place, "offer", ListOptions::ids(held)).await?.into_iter().partition(|o| opened.offers.contains(&o.id)) };
    let theirs = entitlements_of(db, place, &EntitlementFilter { contact_ids: Some(vec![contact_id.to_owned()]), unended_only: true, ..EntitlementFilter::default() }).await?;
    let used = used_up(db, place, contact_id, &offers, &theirs, at_ms).await?;
    let widget_key = assistant_key(portal);
    let home_page = home_page_of(ctx, db, place, portal, &opened).await?;
    let name = business_name(ctx, portal).await?;
    let url = portal_url(ctx, portal).await?;
    Ok(json!({
        "portal": { "id": portal.id, "name": name, "url": url },
        "member": { "contactId": contact_id, "name": member_name(db, place, contact_id).await? },
        "parts": parts,
        "courses": home_courses,
        "communities": communities.iter().map(|c| json!({ "id": c.id, "name": c.name, "coverUrl": community_data(c)["coverUrl"] })).collect::<Vec<_>>(),
        "groupsToJoin": groups_to_join,
        "pages": pages.iter().map(|p| json!({ "id": p.id, "name": p.name })).collect::<Vec<_>>(),
        "events": events.iter().map(|e| json!({ "id": e.id, "name": e.name, "startsAt": match e.data.get("startsAt") { None => Value::Null, Some(v) => v.clone() } })).collect::<Vec<_>>(),
        "offers": offers.iter().filter(|o| !used.contains(&o.id)).map(|o| json!({ "id": o.id, "name": o.name })).collect::<Vec<_>>(),
        "paused": closed.iter().map(|o| json!({ "id": o.id, "name": o.name, "until": opened.paused[&o.id] })).collect::<Vec<_>>(),
        "assistant": if widget_key.is_null() { Value::Null } else { json!({ "widgetKey": widget_key }) },
        "homePage": home_page,
        "booking": parts.contains(&"bookings") && portal.setting("calendarIds").as_array().is_some_and(|ids| !ids.is_empty()),
        "readOnly": read_only,
    }))
}

async fn home_page_of(ctx: &Ctx, db: &Db, place: &Place, portal: &Portal, opened: &Opened) -> Result<Value, Error> {
    let Some(id) = portal.setting("homePageId").as_str() else { return Ok(Value::Null) };
    let Some(row) = find_object(db, place, "page", id, Find::default()).await? else { return Ok(Value::Null) };
    if row.status != "published" {
        return Ok(Value::Null);
    }
    let held = page_holders(db, place, std::slice::from_ref(&row.id)).await?.get(&row.id).cloned().unwrap_or_default();
    if !held.is_empty() && !opens(opened, "page", &row.id) {
        return Ok(Value::Null);
    }
    Ok(match published_page_link(ctx, &row).await? {
        None => Value::Null,
        Some(link) => json!({ "id": row.id, "name": row.name, "url": link["url"], "expiresAt": link["expiresAt"] }),
    })
}

pub async fn member_portal(db: &Db, place: &Place) -> Result<Portal, Error> {
    let portal = portal_of_place(db, place, false).await?;
    if !portal.open() {
        return Err(not_found().into());
    }
    Ok(portal)
}

pub async fn member_part(db: &Db, place: &Place, part: &str) -> Result<Portal, Error> {
    let portal = member_portal(db, place).await?;
    if !part_on(&portal, part) {
        return Err(not_found().into());
    }
    Ok(portal)
}

pub async fn business_name(ctx: &Ctx, portal: &Portal) -> Result<String, Error> {
    match portal.name() {
        Some(name) => Ok(name),
        None => record::business_name(db_of(ctx)?, &place_of(&ctx.tenant)?).await,
    }
}

const PUBLIC_PROFILE: &str = "clients.public-profile.get";
const PUBLIC_LINK: &str = "media.files.public-link";

async fn business_logo(ctx: &Ctx) -> Result<Value, Error> {
    let profile = ctx.tools().call(PUBLIC_PROFILE, json!({})).await?;
    let Some(file) = profile.data().and_then(|p| p["logoFileId"].as_str()) else { return Ok(Value::Null) };
    let link = ctx.tools().call(PUBLIC_LINK, json!({ "id": file })).await?;
    Ok(link.data().map_or(Value::Null, |l| l["publicUrl"].clone()))
}

pub struct MemberEmail {
    pub purpose: &'static str,
    pub key: String,
    pub subject: String,
    pub text: String,
    pub path: String,
    pub button: &'static str,
}

pub async fn tell_member(ctx: &Ctx, db: &Db, place: &Place, contact_id: &str, said: impl FnOnce(&str, &str) -> MemberEmail) -> Result<Value, Error> {
    Ok(match mail_member(ctx, db, place, contact_id, said).await? {
        Mailed::Sent => json!({ "sent": true, "skipped": null }),
        Mailed::Refused(why) => json!({ "sent": false, "skipped": why }),
        Mailed::Nothing(why) => kept(ctx, json!({ "sent": false, "skipped": why })),
    })
}

pub enum Mailed {
    Sent,
    Refused(String),
    Nothing(&'static str),
}

pub async fn mail_member(ctx: &Ctx, db: &Db, place: &Place, contact_id: &str, said: impl FnOnce(&str, &str) -> MemberEmail) -> Result<Mailed, Error> {
    let nothing = |why: &'static str| Ok(Mailed::Nothing(why));
    if !is_member(member_row(db, place, contact_id, false).await?.as_ref()) {
        return nothing("The Member left the portal.");
    }
    let portal = portal_of_place(db, place, false).await?;
    if !portal.open() {
        return nothing("The portal is off.");
    }
    let reach = standard_values(db, place, "contact", &[contact_id.to_owned()], &["email".to_owned()], false).await?;
    if reach.get(contact_id).and_then(|r| r.get("email")).and_then(Value::as_str).unwrap_or("").is_empty() {
        return nothing("The Member has no email.");
    }
    let language = place_language(db, place).await?;
    let mail = said(&business_name(ctx, &portal).await?, language);
    let url = portal_url(ctx, &portal).await?.unwrap_or_default();
    let link = if url.is_empty() { url } else { format!("{}{}", url.strip_suffix('/').unwrap_or(&url), mail.path) };
    let see = words::labelled(language, &words::words(language, mail.button, &[]), &link);
    let sent = ctx
        .tools()
        .call_with(
            "conversations.send",
            json!({ "contactId": contact_id, "channel": "email", "subject": mail.subject, "body": format!("{}\n\n{see}", mail.text), "purpose": mail.purpose, "system": portal_action(language, &link, mail.button) }),
            NestedCallOptions { key: Some(mail.key), ..NestedCallOptions::default() },
        )
        .await?;
    Ok(match sent.into_result() {
        Ok(_) => Mailed::Sent,
        Err(error) => Mailed::Refused(error.message),
    })
}

const CLOSE_ANYWAY: &str = "Tell the person; to close the portal all the same, send evenIfPaying true.";
const AGENT_GET: &str = "live-ai-agents.get";
const AGENT_CHANNELS: &str = "live-ai-agents.channels.set";
const CHANNEL_CONNECT: &str = "channel-accounts.connect";
const WIDGET_CONFIGURE: &str = "live-chat.widgets.configure";

async fn agent_channels(ctx: &Ctx, agent_id: &str, required: bool) -> Result<Option<Vec<String>>, Error> {
    let found = ctx.tools().call(AGENT_GET, json!({ "id": agent_id })).await?;
    let error = match found.into_result() {
        Ok(data) => return Ok(Some(data.get("channelAccountIds").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default())),
        Err(error) => error,
    };
    if !required {
        return Ok(None);
    }
    let code = error.code.as_str();
    Err(if code == "not_found" || code == "forbidden" { not_found().into() } else { error.into() })
}

async fn place_on(ctx: &Ctx, agent_id: &str, channel_account_id: &str, on: bool) -> Result<(), Error> {
    let Some(current) = agent_channels(ctx, agent_id, on).await? else { return Ok(()) };
    let next: Vec<String> = if on {
        let mut all = current.clone();
        all.push(channel_account_id.to_owned());
        unique(&all)
    } else {
        current.iter().filter(|id| id.as_str() != channel_account_id).cloned().collect()
    };
    if next.len() == current.len() && next.iter().all(|id| current.contains(id)) {
        return Ok(());
    }
    let set = ctx.tools().call(AGENT_CHANNELS, json!({ "id": agent_id, "channelAccountIds": next })).await?;
    if let Err(error) = set.into_result() {
        if error.code.as_str() == "invalid_input" {
            return Err(invalid("agentId", &error.message).into());
        }
        return Err(error.into());
    }
    Ok(())
}

fn profile_schema() -> Schema {
    z::object([("timeZone", browser_time_zone().nullable()), ("showMature", z::boolean())])
}

fn profile_out(m: &MemberRow) -> Value {
    let zone = match m.profile.get("timeZone") {
        Some(Value::String(z)) => Value::String(z.clone()),
        _ => Value::Null,
    };
    json!({ "timeZone": zone, "showMature": m.profile.get("showMature") == Some(&Value::Bool(true)) })
}

fn has(input: &Value, key: &str) -> bool {
    input.get(key).is_some()
}

async fn get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let portal = portal_of_place(db_of(&ctx)?, &place_of(&ctx.tenant)?, false).await?;
    portal_out(&ctx, &portal).await
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = portal_of_place(db, &place, true).await?;
    let s = before.settings.clone();
    let mut next = s.clone();
    if let Some(enabled) = input.get("enabled") {
        next["enabled"] = enabled.clone();
    }
    if let Some(name) = input.get("name") {
        next["name"] = match name.as_str() {
            None => Value::Null,
            Some(n) if js::trim(n).is_empty() => Value::Null,
            Some(n) => json!(js::trim(n)),
        };
    }
    next["parts"] = spread(&s["parts"], input.get("parts").unwrap_or(&Value::Null));
    let emails = input.get("emails");
    next["emails"] = json!({
        "invite": spread(&s["emails"]["invite"], emails.and_then(|e| e.get("invite")).unwrap_or(&Value::Null)),
        "signIn": spread(&s["emails"]["signIn"], emails.and_then(|e| e.get("signIn")).unwrap_or(&Value::Null)),
    });
    if let Some(domain) = input.get("domain") {
        next["domain"] = match domain.as_str() {
            None => Value::Null,
            Some(d) => {
                let lower = js::to_lower(&js::trim(d));
                json!(lower.strip_suffix('.').map_or(lower.clone(), str::to_owned))
            }
        };
    }
    if let Some(may) = input.get("membersMayCancel") {
        next["membersMayCancel"] = may.clone();
    }
    let uploads = input.get("uploads");
    let mut up = s["uploads"].clone();
    if let Some(folder) = uploads.and_then(|u| u.get("folderId")) {
        up["folderId"] = folder.clone();
    }
    if let Some(limit) = uploads.and_then(|u| u.get("limitMb")) {
        up["limitMb"] = limit.clone();
    }
    next["uploads"] = up;
    if let Some(ids) = input.get("calendarIds").and_then(Value::as_array) {
        let ids: Vec<Value> = ids.clone();
        refuse_new_hidden_calendars(&ctx, &place, &s["calendarIds"], &json!(ids)).await?;
        next["calendarIds"] = Value::Array(unique(&ids));
    }
    if let Some(home) = input.get("homePageId") {
        next["homePageId"] = home.clone();
    }
    let next = parsed(&settings_schema(), &next)?;
    if let Some(home) = input.get("homePageId").and_then(Value::as_str) {
        if Some(home) != s["homePageId"].as_str() {
            get_object(db, &place, "page", home, Find::default()).await?;
        }
    }
    if let Some(domain) = next["domain"].as_str() {
        if Some(domain) != s["domain"].as_str() {
            if !hostname(domain) {
                return Err(invalid("domain", &format!("{domain} is not a domain name.")).into());
            }
            if !domain_verified(&ctx, domain).await? {
                return Err(invalid(
                    "domain",
                    &format!("{domain} must be verified first: connect it in Sites for the Client portal, then move the portal to it."),
                )
                .into());
            }
        }
    }
    for field in ["invite", "signIn"] {
        let email = &next["emails"][field];
        if js::trim(email["subject"].as_str().unwrap_or("")).is_empty() {
            return Err(invalid(&format!("emails.{field}.subject"), "The email needs a subject.").into());
        }
        if !email["body"].as_str().unwrap_or("").contains("{{ link }}") {
            return Err(invalid(&format!("emails.{field}.body"), "The email must hold {{ link }}, where the sign-in link goes.").into());
        }
    }
    if same_value(&next, &s) {
        return Ok(kept(&ctx, portal_out(&ctx, &before).await?));
    }
    if input["evenIfPaying"] != true {
        check_closing(db, &place, &before, before.published && next["enabled"] == Value::Bool(true), CLOSE_ANYWAY).await?;
    }
    let after = write_portal(db, &place, &before.id, &next, before.published, before.published_at).await?;
    log_portal(&ctx, &before, &after);
    portal_out(&ctx, &after).await
}

async fn publish(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = portal_of_place(db, &place, true).await?;
    let published = input.get("published") != Some(&Value::Bool(false));
    if if published { before.open() } else { !before.published } {
        return Ok(kept(&ctx, portal_out(&ctx, &before).await?));
    }
    if published {
        return portal_out(&ctx, &open_portal(&ctx, db, &place, before).await?).await;
    }
    if input["evenIfPaying"] != true {
        check_closing(db, &place, &before, false, CLOSE_ANYWAY).await?;
    }
    let after = write_portal(db, &place, &before.id, &before.settings, false, before.published_at).await?;
    log_portal(&ctx, &before, &after);
    portal_out(&ctx, &after).await
}

async fn open_portal(ctx: &Ctx, db: &Db, place: &Place, before: Portal) -> Result<Portal, Error> {
    let mut settings = before.settings.clone();
    settings["enabled"] = json!(true);
    let after = write_portal(db, place, &before.id, &settings, true, Some(ctx.now())).await?;
    log_portal(ctx, &before, &after);
    Ok(after)
}

pub async fn open_to_sell(ctx: &Ctx, db: &Db, place: &Place) -> Result<(), Error> {
    let before = portal_of_place(db, place, true).await?;
    if before.open() {
        return Ok(());
    }
    if !may_do(ctx, place, MEMBERSHIPS, RoleAction::ManageSettings).await? {
        return Err(invalid("id", "Buyers open this Offer in your portal, which is not published, and you cannot publish it. Ask someone who can change the portal's settings to publish it first.").into());
    }
    open_portal(ctx, db, place, before).await?;
    Ok(())
}

async fn parts(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let portal = portal_of_place(db_of(&ctx)?, &place_of(&ctx.tenant)?, false).await?;
    Ok(json!({ "parts": portal.setting("parts") }))
}

async fn home(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = member_here(&ctx, db, &place).await?;
    let portal = member_portal(db, &place).await?;
    home_of(&ctx, db, &place, &portal, &contact_id, false).await
}

async fn view_as(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = input["contactId"].as_str().unwrap_or("").to_owned();
    require_contacts(&ctx, db, &place, std::slice::from_ref(&contact_id)).await?;
    live_member(db, &place, &contact_id, false).await?;
    let portal = portal_of_place(db, &place, false).await?;
    let view = home_of(&ctx, db, &place, &portal, &contact_id, true).await?;
    let id = madops_base::ids::new_id();
    let at_ms = ctx.now();
    let made = one(
        db,
        "INSERT INTO membership_objects (sub_account_id, account_id, id, kind, status, name, data, created_at, updated_at, deleted_at)\n         VALUES ($1, $2, $3, 'view', 'logged', 'View as member', $4::jsonb, $5, $5, $5) RETURNING version",
        &[text(&place.sub_account_id), text(&place.account_id), text(&id), Param::json(&json!({ "contactId": contact_id })), at(at_ms)],
    )
    .await?;
    let version = made.as_ref().and_then(|r| r.str("version")).and_then(|v| v.parse::<i64>().ok()).unwrap_or(1);
    ctx.activity.change(ChangeLine::new("membership-view", id, None, Some(json_object(&json!({ "contactId": contact_id, "at": iso(at_ms) }))), None, version));
    Ok(view)
}

async fn assistant(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = portal_of_place(db, &place, true).await?;
    let s = before.settings.clone();
    let agent_id = input["agentId"].as_str().map(str::to_owned);
    if s["assistantAgentId"].as_str() == agent_id.as_deref() {
        return Ok(kept(&ctx, portal_out(&ctx, &before).await?));
    }
    let mut channel_account_id = s["assistantChannelAccountId"].as_str().map(str::to_owned);
    let mut widget_key = s["assistantWidgetKey"].as_str().map(str::to_owned);
    if let Some(agent) = &agent_id {
        agent_channels(&ctx, agent, true).await?;
        if channel_account_id.is_none() || widget_key.is_none() {
            let name = format!("{} portal assistant", business_name(&ctx, &before).await?);
            let connected = ctx.tools().call(CHANNEL_CONNECT, json!({ "channel": "live-chat", "name": name, "credentials": {} })).await?.into_result()?;
            let account = connected.get("connected").and_then(|c| c.get(0)).cloned().unwrap_or(Value::Null);
            let Some(address) = account.get("address").and_then(Value::as_str).filter(|a| !a.is_empty()) else {
                return Err(Error::other("the live-chat Channel account came back without its key"));
            };
            channel_account_id = account.get("id").and_then(Value::as_str).map(str::to_owned);
            widget_key = Some(address.to_owned());
        }
    }
    if let Some(channel) = &channel_account_id {
        if let Some(old) = s["assistantAgentId"].as_str() {
            place_on(&ctx, old, channel, false).await?;
        }
        if let Some(agent) = &agent_id {
            place_on(&ctx, agent, channel, true).await?;
        }
        ctx.tools().call(WIDGET_CONFIGURE, json!({ "channelAccountId": channel, "agentMode": if agent_id.is_none() { "off" } else { "always" } })).await?.into_result()?;
    }
    let mut settings = s.clone();
    settings["assistantAgentId"] = json!(agent_id);
    settings["assistantChannelAccountId"] = json!(channel_account_id);
    settings["assistantWidgetKey"] = json!(widget_key);
    let after = write_portal(db, &place, &before.id, &settings, before.published, before.published_at).await?;
    log_portal(&ctx, &before, &after);
    portal_out(&ctx, &after).await
}

async fn assistant_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    if ctx.tenant.principal.kind == PrincipalKind::Member {
        member_here(&ctx, db, &place).await?;
    }
    let portal = match input.get("portal").and_then(Value::as_str) {
        None => Some(member_portal(db, &place).await?),
        Some(slug) => portal_by_slug(db, &place, slug).await?,
    };
    let Some(portal) = portal.filter(Portal::open) else { return Err(not_found().into()) };
    let widget_key = assistant_key(&portal);
    if widget_key.is_null() {
        return Err(not_found().into());
    }
    Ok(json!({ "widgetKey": widget_key }))
}

async fn name_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let portal = portal_by_slug(db_of(&ctx)?, &place_of(&ctx.tenant)?, input["portal"].as_str().unwrap_or("")).await?.ok_or_else(not_found)?;
    Ok(json!({ "name": business_name(&ctx, &portal).await?, "logoUrl": business_logo(&ctx).await?, "open": portal.open() }))
}

async fn profile_get(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = member_here(&ctx, db, &place).await?;
    member_portal(db, &place).await?;
    Ok(profile_out(&live_member(db, &place, &contact_id, false).await?))
}

async fn profile_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let contact_id = member_here(&ctx, db, &place).await?;
    member_portal(db, &place).await?;
    let before = live_member(db, &place, &contact_id, true).await?;
    let was = profile_out(&before);
    let next = json!({
        "timeZone": if has(&input, "timeZone") { input["timeZone"].clone() } else { was["timeZone"].clone() },
        "showMature": match input.get("showMature") { Some(Value::Bool(b)) => json!(b), _ => was["showMature"].clone() },
    });
    if same_value(&next, &was) {
        return Ok(kept(&ctx, was));
    }
    let mut profile = match &before.profile {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    };
    profile.insert("timeZone".to_owned(), next["timeZone"].clone());
    profile.insert("showMature".to_owned(), next["showMature"].clone());
    let after = put_member(
        db,
        &place,
        &contact_id,
        ctx.now(),
        MemberWrite {
            status: before.status.clone(),
            invited_at: before.invited_at,
            invited_by: before.invited_by.clone(),
            joined_at: before.joined_at,
            removed_at: before.removed_at,
            profile: Value::Object(profile),
        },
    )
    .await?;
    log_member(&ctx, Some(&before), &after);
    Ok(profile_out(&after))
}

fn even_if_paying() -> Schema {
    z::boolean().optional().describe("True once the person knows Members who paid lose what they bought and still wants to close the portal.")
}

pub fn tools() -> Vec<Tool> {
    let get = record_tool(Tool {
        name: "memberships.portal.get",
        title: "Read the Client Portal settings",
        description: "The Sub-account's Client Portal: whether it is on and published, its address (the Brand's portal domain, or a verified custom domain), the parts Members see, its invite and sign-in emails, and what Members may do themselves.",
        input: z::object([]),
        output: portal_out_schema(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        copy: config_copy(),
        includes: PORTAL_URL_CALLS.to_vec(),
        examples: vec![json!({})],
        handler: handler(get),
        ..Tool::default()
    });
    let update = record_tool(Tool {
        name: "memberships.portal.update",
        title: "Change the Client Portal settings",
        description: "Turns the portal on or off and changes its settings: its name, which parts Members see (courses, communities, member pages, events, invoices, files, appointments, Tickets and the catalogue), its invite and sign-in emails, its custom domain (only one Sites has verified), whether Members may cancel their own subscriptions, the folder and size limit for their uploads, the Calendars they book on and its home page. Members see a change at once; a hidden part's addresses answer not found.",
        input: z::object([
            ("enabled", z::boolean().optional()),
            ("name", z::string().max(120).nullable().optional()),
            ("parts", parts_schema().partial().optional()),
            ("emails", z::object([("invite", email_schema().partial().optional()), ("signIn", email_schema().partial().optional())]).optional()),
            ("domain", z::string().max(253).nullable().optional()),
            ("membersMayCancel", z::boolean().optional()),
            ("uploads", z::object([("folderId", ID.clone().nullable().optional()), ("limitMb", z::number().int().min(1).max(500).optional())]).optional()),
            ("calendarIds", z::array(ID.clone()).max(50).optional()),
            ("homePageId", ID.clone().nullable().optional()),
            ("evenIfPaying", even_if_paying()),
        ]),
        output: portal_out_schema(),
        tables: vec!["membership_portals"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::ManageSettings),
        copy: config_copy(),
        includes: PORTAL_URL_CALLS.to_vec(),
        examples: vec![json!({ "enabled": true, "parts": { "bookings": false } }), json!({ "emails": { "invite": { "subject": "Welcome to Acme" } } })],
        handler: handler(update),
        ..Tool::default()
    });
    let publish = record_tool(Tool {
        name: "memberships.portal.publish",
        title: "Publish the Client Portal",
        description: "Publishes the portal (turning it on), so Members can sign in and see the parts shown; or unpublishes it (published: false), so Members see nothing until it is published again and no paid Offer can be bought. Unpublishing is refused while Members who paid still hold what they bought, unless evenIfPaying is true.",
        input: z::object([("published", z::boolean().optional()), ("evenIfPaying", even_if_paying())]),
        output: portal_out_schema(),
        tables: vec!["membership_portals"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::ManageSettings),
        copy: config_copy(),
        includes: PORTAL_URL_CALLS.to_vec(),
        examples: vec![json!({}), json!({ "published": false })],
        handler: handler(publish),
        ..Tool::default()
    });
    let parts = record_tool(Tool {
        name: PORTAL_PARTS_READ,
        title: "Read which parts the Client portal shows",
        description: "For a signed-in Member: which parts of the Client portal the business shows (courses, communities, pages, events, invoices, files, bookings, tickets, catalogue), each on or off. The tool layer asks it before a Member's call of any tool that belongs to a part, and a hidden part's tools are not found.",
        input: z::object([]),
        output: z::object([("parts", parts_schema())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        principals: MEMBER.to_vec(),
        copy: member_data(),
        examples: vec![json!({})],
        handler: handler(parts),
        ..Tool::default()
    });
    let home = record_tool(Tool {
        name: "memberships.portal.home",
        title: "Open a Member's portal home",
        description: "A signed-in Member's home: the parts the business shows, their courses with progress, their communities, member pages and upcoming events, and the Offers they hold, only as far as their entitlements open. Nothing of another Member, Sub-account or portal.",
        input: z::object([]),
        output: home_schema(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        principals: MEMBER.to_vec(),
        copy: member_data(),
        includes: [PORTAL_URL_CALLS.as_slice(), &[PAGE_LINK]].concat(),
        examples: vec![json!({})],
        handler: handler(home),
        ..Tool::default()
    });
    let view_as = record_tool(Tool {
        name: "memberships.portal.view-as",
        title: "View the portal as a Member",
        description: "Shows the portal exactly as one Member sees it, inside the main app, read-only: it cannot post, buy, mark progress or download as them. Opening it is logged. Only Members whose Contact the caller's Role shows them.",
        input: z::object([("contactId", ID.clone())]),
        output: home_schema(),
        tables: vec!["membership_objects"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A view is a record that someone looked; there is nothing to put back."),
        permission: permission(RoleAction::View),
        copy: member_data(),
        includes: [PORTAL_URL_CALLS.as_slice(), &[PAGE_LINK]].concat(),
        examples: vec![json!({ "contactId": EXAMPLE_ID })],
        handler: handler(view_as),
        ..Tool::default()
    });
    let assistant = record_tool(Tool {
        name: "memberships.portal.assistant.update",
        title: "Put an AI agent in the portal",
        description: "Puts one of the Sub-account's AI agents in the Client Portal (it answers from the knowledge base and, for a signed-in Member, from that Member's own Records only, paid from the Wallet as Live AI), or takes it out (agentId null). The portal's chat is a live-chat Channel account of its own, made the first time, which the agent answers always; a visitor who is not signed in gets nothing private. Members see the change at once.",
        input: z::object([("agentId", ID.clone().nullable())]),
        output: portal_out_schema(),
        tables: vec!["membership_portals"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::ManageSettings),
        copy: config_copy(),
        includes: [&[AGENT_GET, AGENT_CHANNELS, CHANNEL_CONNECT, WIDGET_CONFIGURE], PORTAL_URL_CALLS.as_slice()].concat(),
        examples: vec![json!({ "agentId": EXAMPLE_ID }), json!({ "agentId": null })],
        handler: handler(assistant),
        ..Tool::default()
    });
    let assistant_get = record_tool(Tool {
        name: "memberships.portal.assistant.get",
        title: "Open the portal's assistant chat",
        description: "The key of the portal's chat with its AI agent, for the portal's pages: a visitor who is not signed in chats through live-chat.visitor.open, .write and .read with it, as an unverified sender who gets nothing private (sign-in, or a one-time code to the email on file, comes first); a signed-in Member through live-chat.member.write and .read. Not found while the portal is unpublished or has no assistant.",
        input: z::object([("portal", z::string().min(1).max(100).optional())]),
        output: z::object([("widgetKey", z::string())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        principals: [PRINCIPALS.as_slice(), MEMBER.as_slice(), &[PrincipalKind::Visitor]].concat(),
        visitor: Some(portal_visitor()),
        copy: member_data(),
        examples: vec![json!({}), json!({ "portal": "a5e7905efe404975a8dddcd4" })],
        handler: handler(assistant_get),
        ..Tool::default()
    });
    let name_get = record_tool(Tool {
        name: "memberships.portal.name.get",
        title: "Read the portal's name and logo",
        description: "The name and logo Members see at the head of the portal and on its sign-in, join and reset pages: the portal's own name, else the business's (the Sub-account's), and the logo of its Business profile (null when it has none); and whether it is open (false while it is off or unpublished, when nobody can sign in).",
        input: z::object([("portal", z::string().min(1).max(100))]),
        output: z::object([("name", z::string()), ("logoUrl", z::string().nullable()), ("open", z::boolean())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        principals: [PRINCIPALS.as_slice(), &[PrincipalKind::Visitor]].concat(),
        visitor: Some(VisitorEntry { may_call: vec![PUBLIC_PROFILE, PUBLIC_LINK], ..portal_visitor() }),
        copy: member_data(),
        includes: vec![PUBLIC_PROFILE, PUBLIC_LINK],
        examples: vec![json!({ "portal": "a5e7905efe404975a8dddcd4" })],
        handler: handler(name_get),
        ..Tool::default()
    });
    let profile_get = record_tool(Tool {
        name: "memberships.portal.profile.get",
        title: "Read my portal profile",
        description: "A signed-in Member's own portal profile: the time zone events show in (null: each event's own) and whether posts marked mature show to them.",
        input: z::object([]),
        output: profile_schema(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        principals: MEMBER.to_vec(),
        copy: member_data(),
        examples: vec![json!({})],
        handler: handler(profile_get),
        ..Tool::default()
    });
    let profile_update = record_tool(Tool {
        name: "memberships.portal.profile.update",
        title: "Change my portal profile",
        description: "A signed-in Member changes their own portal profile: the time zone events show in (a named IANA zone such as Europe/Paris; null shows each event in its own) and whether posts marked mature show to them. Only their own; undo puts it back.",
        input: z::object([("timeZone", browser_time_zone().nullable().optional()), ("showMature", z::boolean().optional())]),
        output: profile_schema(),
        tables: vec!["membership_members"],
        action_class: ActionClass::Reversible,
        undo_by: UndoBy::Doer,
        permission: permission(RoleAction::Edit),
        principals: MEMBER.to_vec(),
        copy: member_data(),
        examples: vec![json!({ "timeZone": "Europe/Paris" }), json!({ "showMature": true })],
        handler: handler(profile_update),
        ..Tool::default()
    });
    vec![get, update, publish, parts, home, view_as, assistant, assistant_get, name_get, profile_get, profile_update]
}

pub fn portal_visitor() -> VisitorEntry {
    VisitorEntry {
        turnstile: false,
        token: Arc::new(|input: &Value| input.get("portal").and_then(Value::as_str).map(|value| PublicToken { kind: PORTAL_TOKEN.to_owned(), value: value.to_owned() })),
        host: false,
        portal_host: false,
        form_on: None,
        may_call: Vec::new(),
        own_object: false,
        proves: None,
        allowed_hosts: None,
    }
}
