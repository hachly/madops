// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, LazyLock};

use madops_base::context::{CallResult, Ctx, NestedCallOptions, OutsideAgain, OutsideOptions, kept};
use madops_base::db::{Db, Param, Row};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::ids::new_id;
use madops_base::js::{date_parse, encode_uri_component};
use madops_base::json::{iso_ms, num, same_value};
use madops_base::kit::attempts::{AttemptRule, define_attempt_limit};
use madops_base::kit::{NewPublicToken, VISITOR_SENDS, add_public_token, bare_token, bearer_text, count_visitor_sends, event_job_input};
use madops_base::record::asked::unseen_ids;
use madops_base::record::country::place_language;
use madops_base::record::cursor::{list_key, read_cursor, write_cursor};
use madops_base::record::schemas::ID;
use madops_base::record::util::acting_user;
use madops_base::record::{EXAMPLE_ID, Place, changed, contact_sight, db_of, not_found, one, place_country, place_of, place_zone, record_tool, rows};
use madops_base::seams::engine::{ScheduledEventInput, cancel_events, due_event, schedule_event, take_due};
use madops_base::seams::rooms::{LiveRooms, RoomAccess, live_rooms};
use madops_base::shared::hidden_addresses::hidden_addresses;
use madops_base::shared::js;
use madops_base::shared::recurrence::LAST_DAY_WORDS;
use madops_base::shared::wall_clock::{date_of, offset_at};
use madops_base::shared::words;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, AttemptLimit, Permission, PublicToken, RoleAction, Tool, UndoRule, VisitorEntry, handler, WhenPaused};
use madops_base::z::{self, Schema};
use madops_base::{Module, params};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::deps::{Deps, deps, now_iso, project_out, site_url};
use crate::format::Problem;
use crate::new_project::{NewProject, brand_styles, insert_new_project};
use crate::save::refuse;
use crate::schemas::{instant, project};
use crate::starters::start_files;
use crate::store::{LoadOptions, MODULE, ProjectRow, require_project, set_settings};
use crate::visitors::site::visitor_hosts;
use crate::webinars::{
    ATTENDED, DEFAULT_MINUTES, JOIN_EARLY_MS, MISSED, MOVED, REPLAY_DAYS, Replay, SESSION_OVER, REGISTERED, REGISTERED_AGAIN, REGISTRANT_KIND, REMINDER_DUE, REMINDERS_MS, ROOM_KIND, WEBINAR_TOKEN, device_pass, duration_of, end_of, is_occurrence, local_time_problem,
    next_occurrence, over, registrant_event, replay_of, room_name, rule_problem, session_named, session_out, sessions_of, tell_moved, time_now, time_zone_problem, watch_parts, watch_token, webinar_of_token,
};
use madops_base::digest::sha256_hex as sha256;
use madops_base::json::str_of as text;

static ERASED_ADDRESS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^erased-[0-9a-f-]+@erased\.invalid$").expect("erased address"));

const LINK_AGAIN: &str = "sites.webinars.link-again";

fn link_again() -> AttemptLimit {
    define_attempt_limit(
        LINK_AGAIN,
        "place",
        AttemptRule { slow_after: None, pause_after: 3, pause_ms: 3_600_000, quiet_ms: 3_600_000 },
        "skip",
        "none",
        "Past this limit the link is not emailed again; the answer is the same.",
    )
}

const VIDEO_GET: &str = "memberships.videos.get";
const VIDEO_REPLAY: &str = "memberships.videos.replay";
const IMPORT_RECORDING: &str = "memberships.videos.import-recording";
const KEEP_DUE: &str = "sites.webinar.recording";
const KEEP_TOOL: &str = "sites.webinars.recordings.keep";
const KEEP_EVERY_MS: i64 = 5 * 60_000;
const KEEP_TRIES: f64 = 12.0;
const REPLAY_LINK_MS: i64 = 24 * 3_600_000;

fn watch_stream() -> Schema {
    z::object([
        ("videoId", ID.clone()),
        ("url", z::string()),
        ("query", z::string()),
        ("expiresAt", instant()),
        ("thumbnailUrl", z::string().nullable()),
        ("captions", z::array(z::object([("language", z::string()), ("label", z::string()), ("url", z::string())]))),
        ("session", z::string()),
        ("durationSeconds", z::number()),
    ])
}

fn recurrence_schema() -> Schema {
    z::object([("rule", z::string().max(500.0)), ("timeZone", z::string()), ("startsAt", z::string())])
}

fn session_out_schema() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("startsAt", instant().nullable()),
        ("recurrence", recurrence_schema().nullable()),
        ("mode", z::enumeration(&["live", "recording"])),
        ("recordingVideoId", ID.clone().nullable()),
        ("durationMinutes", z::number().int()),
    ])
}

fn session_in_schema() -> Schema {
    z::object([
        ("id", ID.clone().optional()),
        ("startsAt", instant().nullable().optional()),
        ("recurrence", z::object([("rule", z::string().max(500.0).describe(LAST_DAY_WORDS)), ("timeZone", z::string().optional()), ("startsAt", z::string())]).nullable().optional()),
        ("mode", z::enumeration(&["live", "recording"])),
        ("recordingVideoId", ID.clone().nullable().optional()),
        ("durationMinutes", z::number().int().min(5.0).max(1_440.0).optional()),
    ])
}

fn replay_schema() -> Schema {
    z::object([("on", z::boolean()), ("days", z::number().int()), ("email", z::boolean())])
}

fn webinar_out_schema() -> Schema {
    z::object([("webinarId", ID.clone()), ("projectId", ID.clone()), ("sessions", z::array(session_out_schema())), ("replay", replay_schema()), ("registrants", z::number().int())])
}

struct Registrant {
    id: String,
    project_id: String,
    session_id: String,
    starts_at: String,
    contact_id: Option<String>,
    email: String,
    device_hash: Option<String>,
    opened_at: Option<String>,
    attended_at: Option<String>,
    version: i64,
}

fn registrant_of(row: &Row) -> Registrant {
    Registrant {
        id: row.string("id"),
        project_id: row.string("project_id"),
        session_id: row.string("session_id"),
        starts_at: row.string("starts_at"),
        contact_id: row.str("contact_id"),
        email: row.string("email"),
        device_hash: row.str("device_hash"),
        opened_at: row.str("opened_at"),
        attended_at: row.str("attended_at"),
        version: row.i64("version").unwrap_or(0),
    }
}

struct Room {
    id: String,
    room: String,
    status: String,
    recording: bool,
    video_id: Option<String>,
    version: i64,
}

fn room_of(row: &Row) -> Room {
    Room { id: row.string("id"), room: row.string("room"), status: row.string("status"), recording: row.bool("recording").unwrap_or(false), video_id: row.str("video_id"), version: row.i64("version").unwrap_or(0) }
}

const REGISTRANT: &str = "SELECT id, project_id, session_id, starts_at, contact_id, email, device_hash, opened_at, CASE WHEN attendance_kept THEN attended_at WHEN starts_at < now() THEN opened_at END AS attended_at, version::text AS version FROM sites_webinar_registrants";
const ROOM: &str = "SELECT id, room, status, recording, video_id, version::text AS version FROM sites_webinar_rooms";

async fn webinar_project(ctx: &Ctx, db: &Db, place: &Place, id: &str, lock: bool) -> Result<ProjectRow, Error> {
    let project = require_project(db, place, id, &now_iso(ctx), LoadOptions { lock, ..LoadOptions::default() }).await?;
    if project.type_ != "webinar" {
        return Err(refuse(&[Problem::new("webinarId", format!("{} is a {}, not a webinar.", project.name, project.type_))]));
    }
    Ok(project)
}

async fn registrant_count(db: &Db, place: &Place, project_id: &str) -> Result<i64, Error> {
    let found = one(db, "SELECT count(*)::text AS n FROM sites_webinar_registrants WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3", params![&place.sub_account_id, &place.account_id, project_id]).await?;
    Ok(found.and_then(|r| r.i64("n")).unwrap_or(0))
}

async fn webinar_out(db: &Db, place: &Place, project: &ProjectRow) -> Result<Map<String, Value>, Error> {
    let mut out = Map::new();
    out.insert("webinarId".into(), json!(project.id));
    out.insert("projectId".into(), json!(project.id));
    out.insert("sessions".into(), Value::Array(sessions_of(&project.settings).iter().map(session_out).collect()));
    out.insert("replay".into(), replay_of(&project.settings).out());
    out.insert("registrants".into(), json!(registrant_count(db, place, &project.id).await?));
    Ok(out)
}

fn base_url(all: &Deps, project: &ProjectRow) -> String {
    match &project.domain {
        Some(domain) => format!("https://{domain}/"),
        None => site_url(all, &project.site_key),
    }
}

fn watch_url(all: &Deps, project: &ProjectRow, registrant_id: &str) -> Result<String, Error> {
    Ok(format!("{}watch/{}", base_url(all, project), watch_token(&all.preview_key()?, &project.id, registrant_id)))
}

async fn sessions_from(ctx: &Ctx, given: &[Value], current: &[Value]) -> Result<Vec<Value>, Error> {
    let mut problems: Vec<Problem> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut out: Vec<Value> = Vec::new();
    let now = ctx.now();
    for (i, s) in given.iter().enumerate() {
        let at = format!("sessions.{i}");
        let given_id = text(s, "id");
        let before = given_id.and_then(|id| current.iter().find(|c| text(c, "id") == Some(id)));
        if let Some(id) = given_id
            && seen.iter().any(|s| s == id)
        {
            problems.push(Problem::new(format!("{at}.id"), "Two sessions have the same id."));
        }
        let starts_at = s.get("startsAt").cloned().unwrap_or(Value::Null);
        let recurrence = s.get("recurrence").cloned().unwrap_or(Value::Null);
        if !starts_at.is_null() && !recurrence.is_null() {
            problems.push(Problem::new(at.clone(), "A session starts once (startsAt) or repeats (recurrence), not both."));
        }
        if starts_at.is_null() && recurrence.is_null() {
            problems.push(Problem::new(format!("{at}.startsAt"), "Give the session a start time, or a rule it repeats by."));
        }
        let mut rec = Value::Null;
        if !recurrence.is_null() {
            let zone = text(&recurrence, "timeZone").map(js::trim).unwrap_or("").to_owned();
            if zone.is_empty() {
                problems.push(Problem::new(format!("{at}.recurrence.timeZone"), "A repeating session needs its time zone, such as Europe/Paris, so its time stays right across clock changes."));
            } else if let Some(problem) = time_zone_problem(&zone) {
                problems.push(Problem::new(format!("{at}.recurrence.timeZone"), problem));
            }
            let rule = text(&recurrence, "rule").unwrap_or("");
            if let Some(wrong) = rule_problem(rule) {
                problems.push(Problem::new(format!("{at}.recurrence.rule"), wrong));
            }
            let local = text(&recurrence, "startsAt").unwrap_or("");
            if let Some(wrong) = local_time_problem(local) {
                problems.push(Problem::new(format!("{at}.recurrence.startsAt"), wrong));
            }
            rec = json!({ "rule": js::trim(rule), "timeZone": zone, "startsAt": local });
        }
        let before_video = before.and_then(|b| b.get("recordingVideoId")).and_then(Value::as_str);
        let video_id: Option<String> = match s.get("recordingVideoId") {
            None => before_video.map(str::to_owned),
            Some(given) => given.as_str().map(str::to_owned),
        };
        if let Some(video) = &video_id
            && Some(video.as_str()) != before_video
        {
            match ctx.tools().call(VIDEO_GET, json!({ "id": video })).await? {
                CallResult::Ok { .. } => {}
                CallResult::Err(error) => {
                    if error.code != ErrorCode::NotFound {
                        return Err(error.into());
                    }
                    problems.push(Problem::new(format!("{at}.recordingVideoId"), "There is no such video in this Sub-account's video library."));
                }
            }
        }
        let id = before.and_then(|b| text(b, "id")).or(given_id).map_or_else(new_id, str::to_owned);
        seen.push(id.clone());
        let before_rule = before.and_then(|b| b.get("recurrence")).filter(|r| !r.is_null());
        let same_rule = before_rule.is_some_and(|r| !rec.is_null() && same_value(r, &rec));
        let since = if rec.is_null() {
            Value::Null
        } else if same_rule {
            before.and_then(|b| b.get("since")).filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null)
        } else if problems.is_empty() {
            json!(date_of(now, text(&rec, "timeZone").unwrap_or("")).as_str())
        } else {
            Value::Null
        };
        let duration = s.get("durationMinutes").cloned().or_else(|| before.and_then(|b| b.get("durationMinutes")).filter(|v| !v.is_null()).cloned()).unwrap_or(json!(DEFAULT_MINUTES));
        let mut session = Map::new();
        session.insert("id".into(), json!(id));
        session.insert("startsAt".into(), starts_at);
        session.insert("recurrence".into(), rec);
        session.insert("mode".into(), s.get("mode").cloned().unwrap_or(Value::Null));
        session.insert("recordingVideoId".into(), json!(video_id));
        session.insert("durationMinutes".into(), duration);
        session.insert("since".into(), since);
        out.push(Value::Object(session));
    }
    if !problems.is_empty() {
        return Err(refuse(&problems));
    }
    Ok(out)
}

fn with_webinar(settings: &Value, key: &str, value: Value) -> Value {
    let mut next = settings.as_object().cloned().unwrap_or_default();
    let mut webinar = next.get("webinar").and_then(Value::as_object).cloned().unwrap_or_default();
    webinar.insert(key.to_owned(), value);
    next.insert("webinar".into(), Value::Object(webinar));
    Value::Object(next)
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let sessions = sessions_from(&ctx, input.get("sessions").and_then(Value::as_array).map_or(&[][..], Vec::as_slice), &[]).await?;
    let id = new_id();
    let now = now_iso(&ctx);
    let name = text(&input, "name").unwrap_or("");
    let files = start_files("webinar", name, &id, &brand_styles(&ctx).await?, None, &[], None);
    insert_new_project(&ctx, db, &place, &id, NewProject { name, type_: "webinar", origin: json!({ "kind": "blank" }) }, &files, &now).await?;
    let project = require_project(db, &place, &id, &now, LoadOptions::default()).await?;
    let settings = with_webinar(&with_webinar(&project.settings, "sessions", json!(sessions)), "replay", Replay { on: true, days: REPLAY_DAYS, email: true }.out());
    set_settings(&ctx, db, &place, &project, &settings, &now).await?;
    add_public_token(db, &NewPublicToken { kind: WEBINAR_TOKEN.to_owned(), value: Some(id.clone()), plain: true, ..NewPublicToken::default() }).await?;
    let saved = require_project(db, &place, &id, &now, LoadOptions::default()).await?;
    let mut out = Map::new();
    out.insert("project".into(), project_out(&all, &saved).await?);
    out.extend(webinar_out(db, &place, &saved).await?);
    Ok(Value::Object(out))
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let project = webinar_project(&ctx, db, &place, text(&input, "webinarId").unwrap_or(""), false).await?;
    Ok(Value::Object(webinar_out(db, &place, &project).await?))
}

async fn registrants(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let project = webinar_project(&ctx, db, &place, text(&input, "webinarId").unwrap_or(""), false).await?;
    let session_id = text(&input, "sessionId");
    let attendance = text(&input, "attendance");
    let key = list_key(&json!({ "list": "sites.webinars.registrants.list", "webinarId": project.id, "sessionId": session_id, "attendance": attendance }));
    let offset = match text(&input, "cursor") {
        None => 0,
        Some(cursor) => read_cursor(cursor, &key)?,
    };
    let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(50);
    let all = rows(
        db,
        "SELECT id, project_id, session_id, starts_at, contact_id, email, device_hash, opened_at, CASE WHEN attendance_kept THEN attended_at WHEN starts_at < now() THEN opened_at END AS attended_at, version::text AS version, created_at FROM sites_webinar_registrants
          WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND ($4::uuid IS NULL OR session_id = $4) ORDER BY created_at DESC, id DESC",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(project.id.as_str()), session_id.map_or(Param::Null, Param::from)],
    )
    .await?;
    let contacts: Vec<String> = all.iter().filter_map(|row| row.str("contact_id")).collect();
    let hidden = unseen_ids(&ctx, &place, &contacts).await?;
    let rooms: HashMap<(String, i64), Room> = rows(
        db,
        &format!("{} WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3", ROOM.replacen("SELECT ", "SELECT session_id, starts_at, ", 1)),
        params![&place.sub_account_id, &place.account_id, &project.id],
    )
    .await?
    .iter()
    .map(|r| ((r.string("session_id"), r.ms("starts_at").unwrap_or(0)), room_of(r)))
    .collect();
    let went = |r: &Row| -> &'static str {
        let session = session_named(&project.settings, &r.string("session_id"));
        let at = time_now(session.as_ref(), r.ms("starts_at").unwrap_or(0), ctx.now());
        if r.str("attended_at").is_some() {
            "attended"
        } else if held(session.as_ref(), at, rooms.get(&(r.string("session_id"), at)), ctx.now()) {
            "missed"
        } else {
            "registered"
        }
    };
    let seen: Vec<(&Row, &'static str)> = all.iter().filter(|r| r.str("contact_id").is_none_or(|id| !hidden.contains(&id))).map(|r| (r, went(r))).collect();
    let count = |which: &str| seen.iter().filter(|(_, how)| *how == which).count();
    let counts = json!({ "all": seen.len(), "attended": count("attended"), "missed": count("missed") });
    let shown: Vec<&(&Row, &'static str)> = seen.iter().filter(|(_, how)| attendance.is_none_or(|a| a == *how)).collect();
    let email_hidden = hidden_addresses(&contact_sight(&ctx, &place).await?.hidden_fields).email;
    let start = (offset.max(0) as usize).min(shown.len());
    let end = (start + limit as usize).min(shown.len());
    let page: Vec<Value> = shown[start..end]
        .iter()
        .map(|(r, how)| {
            let row = registrant_of(r);
            json!({
                "id": row.id,
                "sessionId": row.session_id,
                "startsAt": row.starts_at,
                "contactId": row.contact_id,
                "email": if email_hidden || ERASED_ADDRESS.is_match(&row.email) { Value::Null } else { json!(row.email) },
                "registeredAt": r.string("created_at"),
                "openedAt": row.opened_at,
                "attendedAt": row.attended_at,
                "attendance": how,
            })
        })
        .collect();
    let cursor = if shown.len() as i64 > offset + limit { Value::String(write_cursor(offset + limit, &key)) } else { Value::Null };
    Ok(json!({ "registrants": page, "counts": counts, "cursor": cursor }))
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let project = webinar_project(&ctx, db, &place, text(&input, "webinarId").unwrap_or(""), true).await?;
    let current = sessions_of(&project.settings);
    let sessions = sessions_from(&ctx, input.get("sessions").and_then(Value::as_array).map_or(&[][..], Vec::as_slice), &current).await?;
    add_public_token(db, &NewPublicToken { kind: WEBINAR_TOKEN.to_owned(), value: Some(project.id.clone()), plain: true, ..NewPublicToken::default() }).await?;
    if same_value(&json!(sessions), &json!(current)) {
        return Ok(kept(&ctx, Value::Object(webinar_out(db, &place, &project).await?)));
    }
    set_settings(&ctx, db, &place, &project, &with_webinar(&project.settings, "sessions", json!(sessions)), &now_iso(&ctx)).await?;
    tell_moved(&ctx, &place, &project.id).await?;
    let saved = require_project(db, &place, &project.id, &now_iso(&ctx), LoadOptions::default()).await?;
    Ok(Value::Object(webinar_out(db, &place, &saved).await?))
}

async fn update_replay(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let project = webinar_project(&ctx, db, &place, text(&input, "webinarId").unwrap_or(""), true).await?;
    let was = replay_of(&project.settings);
    let flag = |key: &str, was: bool| input.get(key).and_then(Value::as_bool).unwrap_or(was);
    let next = Replay { on: flag("on", was.on), days: input.get("days").and_then(Value::as_i64).unwrap_or(was.days), email: flag("email", was.email) }.out();
    if same_value(&next, &was.out()) {
        return Ok(kept(&ctx, Value::Object(webinar_out(db, &place, &project).await?)));
    }
    set_settings(&ctx, db, &place, &project, &with_webinar(&project.settings, "replay", next), &now_iso(&ctx)).await?;
    let saved = require_project(db, &place, &project.id, &now_iso(&ctx), LoadOptions::default()).await?;
    Ok(Value::Object(webinar_out(db, &place, &saved).await?))
}

fn held(session: Option<&Value>, at: i64, room: Option<&Room>, now: i64) -> bool {
    match session.and_then(|s| text(s, "mode")) {
        Some("recording") => now >= end_of(session, at),
        Some("live") => room.is_some_and(|r| r.status == "ended" || over(session, at, now)),
        _ => false,
    }
}

async fn plan_over(ctx: &Ctx, db: &Db, id: &str, at: i64) -> Result<(), Error> {
    schedule_event(
        db,
        &ScheduledEventInput {
            record_kind: Some(REGISTRANT_KIND.to_owned()),
            record_id: Some(id.to_owned()),
            data: Some(Map::new()),
            now: Some(ctx.now()),
            ..ScheduledEventInput::new(format!("sites.webinar.over.{id}"), SESSION_OVER, iso_ms(at))
        },
    )
    .await?;
    Ok(())
}

async fn plan_reminders(ctx: &Ctx, db: &Db, id: &str, at: i64) -> Result<(), Error> {
    for ahead in REMINDERS_MS {
        let key = format!("sites.webinar.reminder.{id}.{ahead}");
        if at - ahead <= ctx.now() {
            cancel_events(db, &key).await?;
            continue;
        }
        schedule_event(
            db,
            &ScheduledEventInput {
                record_kind: Some(REGISTRANT_KIND.to_owned()),
                record_id: Some(id.to_owned()),
                data: Some(Map::new()),
                now: Some(ctx.now()),
                ..ScheduledEventInput::new(key, REMINDER_DUE, iso_ms(at - ahead))
            },
        )
        .await?;
    }
    Ok(())
}

async fn email_again(ctx: &Ctx, row: &Registrant) -> Result<bool, Error> {
    if ctx.services.count_attempt(LINK_AGAIN, &row.id).await?.get("skipped").is_some() || count_visitor_sends(ctx, std::slice::from_ref(&row.email), None).await?.is_some() {
        return Ok(false);
    }
    ctx.activity.event(registrant_event(REGISTERED_AGAIN, &row.id, json!({ "webinarId": row.project_id, "sessionId": row.session_id })));
    Ok(true)
}

async fn send_link(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let (link, _) = watch_parts(text(&input, "token").unwrap_or(""));
    let found = one(db, &format!("{REGISTRANT} WHERE sub_account_id = $1 AND account_id = $2 AND token_hash = $3"), params![&place.sub_account_id, &place.account_id, sha256(link)]).await?;
    let Some(row) = found.as_ref().map(registrant_of) else { return Err(not_found().into()) };
    let answer = json!({ "requested": true });
    Ok(if email_again(&ctx, &row).await? { answer } else { kept(&ctx, answer) })
}

async fn register(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let project = require_project(db, &place, text(&input, "webinarId").unwrap_or(""), &now_iso(&ctx), LoadOptions::default()).await?;
    if project.type_ != "webinar" || project.live.is_null() {
        return Err(not_found().into());
    }
    let Some(session) = session_named(&project.settings, text(&input, "sessionId").unwrap_or("")) else {
        return Err(refuse(&[Problem::new("sessionId", "This webinar has no such session.")]));
    };
    let at = date_parse(text(&input, "startsAt").unwrap_or("")).unwrap_or(0);
    let ended = at + duration_of(Some(&session)) * 60_000 <= ctx.now();
    if !is_occurrence(&session, at) || ended {
        let message = if ended { "That session has already taken place." } else { "That is not when this session takes place: pick one of its dates." };
        return Err(refuse(&[Problem::new("startsAt", message)]));
    }
    let session_id = text(&session, "id").unwrap_or("").to_owned();
    let email = js::to_lower(text(&input, "email").unwrap_or(""));
    let again = one(
        db,
        &format!("{REGISTRANT} WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND session_id = $4 AND (starts_at = $5 OR ($7 AND starts_at > $8)) AND lower(email) = $6 ORDER BY starts_at = $5 DESC LIMIT 1"),
        params![&place.sub_account_id, &place.account_id, &project.id, &session_id, iso_ms(at), &email, text(&session, "startsAt").is_some(), iso_ms(ctx.now() - duration_of(Some(&session)) * 60_000)],
    )
    .await?;
    if let Some(again) = again.as_ref().map(registrant_of) {
        let answer = json!({ "registrantId": again.id, "contactId": null, "watchUrl": null });
        return Ok(if email_again(&ctx, &again).await? { answer } else { kept(&ctx, answer) });
    }
    if let Some(refused) = count_visitor_sends(&ctx, std::slice::from_ref(&email), None).await? {
        return Err(refused.into());
    }
    let tag = js::slice(&format!("Webinar: {}", project.name), 0, Some(100));
    let mut upsert = Map::new();
    upsert.insert("email".into(), input.get("email").cloned().unwrap_or(Value::Null));
    if let Some(first) = text(&input, "firstName").filter(|t| !t.is_empty()) {
        upsert.insert("firstName".into(), json!(first));
    }
    if let Some(last) = text(&input, "lastName").filter(|t| !t.is_empty()) {
        upsert.insert("lastName".into(), json!(last));
    }
    upsert.insert("tags".into(), json!([tag]));
    upsert.insert("source".into(), json!(js::slice(&format!("Webinar: {}", project.name), 0, Some(200))));
    upsert.insert("attribution".into(), json!({ "via": "form" }));
    upsert.insert("updatesMatched".into(), json!(true));
    let fitted = crate::tools::submit::fit_contact(&ctx, upsert, &Map::new()).await?;
    if let Some(bad) = fitted.unused.iter().find(|u| u["field"] == json!("email")) {
        return Err(refuse(&[Problem::new("email", text(bad, "reason").unwrap_or(""))]));
    }
    let contact_id = fitted.contact_id;
    let id = new_id();
    let now = now_iso(&ctx);
    let state = json!({ "projectId": project.id, "sessionId": session_id, "startsAt": iso_ms(at), "contactId": contact_id, "email": email });
    db.execute(
        "INSERT INTO sites_webinar_registrants (sub_account_id, account_id, id, project_id, session_id, starts_at, contact_id, email, token_hash, created_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        params![&place.sub_account_id, &place.account_id, &id, &project.id, &session_id, iso_ms(at), contact_id.clone(), &email, sha256(&watch_token(&all.preview_key()?, &project.id, &id)), &now],
    )
    .await?;
    changed(&ctx, REGISTRANT_KIND, &id, None, (&state, 1));
    ctx.activity.event(registrant_event(REGISTERED, &id, json!({ "webinarId": project.id, "sessionId": session_id, "contactId": contact_id })));
    plan_reminders(&ctx, db, &id, at).await?;
    plan_over(&ctx, db, &id, end_of(Some(&session), at)).await?;
    Ok(json!({ "registrantId": id, "contactId": null, "watchUrl": watch_url(&all, &project, &id)? }))
}

async fn load_room(db: &Db, place: &Place, project_id: &str, session_id: &str, at: i64, lock: bool) -> Result<Option<Room>, Error> {
    let sql = format!("{ROOM} WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND session_id = $4 AND starts_at = $5 {}", if lock { "FOR UPDATE" } else { "" });
    Ok(one(db, &sql, params![&place.sub_account_id, &place.account_id, project_id, session_id, iso_ms(at)]).await?.as_ref().map(room_of))
}

async fn plan_keep(ctx: &Ctx, db: &Db, room_id: &str, name: &str, tries: f64, at: i64) -> Result<(), Error> {
    let mut data = Map::new();
    data.insert("roomId".into(), json!(room_id));
    data.insert("name".into(), json!(name));
    data.insert("tries".into(), num(tries));
    schedule_event(
        db,
        &ScheduledEventInput {
            record_kind: Some(ROOM_KIND.to_owned()),
            record_id: Some(room_id.to_owned()),
            data: Some(data),
            now: Some(ctx.now()),
            tool: Some(KEEP_TOOL.to_owned()),
            ..ScheduledEventInput::new(format!("{KEEP_DUE}:{room_id}"), KEEP_DUE, at)
        },
    )
    .await?;
    Ok(())
}

async fn watch(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let token = bare_token(text(&input, "token").unwrap_or(""));
    let Some(project_id) = webinar_of_token(token) else { return Err(not_found().into()) };
    let (link, pass) = watch_parts(token);
    let Some(row) = one(db, &format!("{REGISTRANT} WHERE sub_account_id = $1 AND account_id = $2 AND project_id = $3 AND token_hash = $4 FOR UPDATE"), params![&place.sub_account_id, &place.account_id, &project_id, sha256(link)])
        .await?
        .as_ref()
        .map(registrant_of)
    else {
        return Err(not_found().into());
    };
    let locked_to = row.device_hash.clone();
    let project = require_project(db, &place, &project_id, &now_iso(&ctx), LoadOptions::default()).await?;
    if project.live.is_null() {
        return Err(not_found().into());
    }
    let device = sha256(text(&input, "deviceToken").unwrap_or(""));
    let elsewhere = locked_to.as_ref().filter(|l| **l != device);
    if let Some(held) = elsewhere
        && pass != Some(device_pass(&all.preview_key()?, &row.id, held).as_str())
    {
        return Err(ToolError::forbidden("This watch link belongs to the person who registered, on the device they first opened it on.").into());
    }
    let now = ctx.now();
    let session = session_named(&project.settings, &row.session_id);
    let at = time_now(session.as_ref(), date_parse(&row.starts_at).unwrap_or(0), now);
    let mode = session.as_ref().and_then(|s| text(s, "mode"));
    let room = if mode == Some("live") { load_room(db, &place, &project.id, &row.session_id, at, false).await? } else { None };
    let done = held(session.as_ref(), at, room.as_ref(), now);
    let video = if mode == Some("live") { room.as_ref().and_then(|r| r.video_id.as_deref()) } else { session.as_ref().and_then(|s| text(s, "recordingVideoId")) };
    let settings = replay_of(&project.settings);
    let until = settings.until(end_of(session.as_ref(), at));
    let replays = done && settings.on && now < until && (video.is_some() || room.as_ref().is_some_and(|r| r.recording && !over(session.as_ref(), at, now)));
    let ended = replays || over(session.as_ref(), at, now) || room.as_ref().is_some_and(|r| r.status == "ended");
    let mut room_url = Value::Null;
    let mut recording_notice = false;
    if mode == Some("live") && !ended {
        let live = room.as_ref().filter(|r| r.status == "live");
        recording_notice = live.is_some_and(|r| r.recording);
        if let (Some(room), Some(rooms), Some(url)) = (live, live_rooms(&ctx.services.seams()), all.rooms_url.as_ref())
            && now >= at - JOIN_EARLY_MS
        {
            let token = rooms.token(&room.room, &format!("registrant:{}", row.id), Some(RoomAccess::Watch)).await?;
            room_url = json!(format!("{url}?access_token={}", encode_uri_component(&token)));
        }
    }
    let mut stream = Value::Null;
    let position = if replays { 0 } else { 0.max((now - at).div_euclid(1000)) };
    let asked = video.and_then(|video| {
        if replays {
            Some(json!({ "videoId": video, "startedAt": iso_ms(now), "until": iso_ms(until.min(now + REPLAY_LINK_MS)) }))
        } else {
            (mode == Some("recording") && now >= at && !ended).then(|| json!({ "videoId": video, "startedAt": iso_ms(at) }))
        }
    });
    if let Some(asked) = asked
        && let CallResult::Ok { data: played, .. } = ctx.tools().call(VIDEO_REPLAY, asked).await?
    {
        let field = |key: &str| played.get(key).cloned().unwrap_or(Value::Null);
        let mut out = Map::new();
        for key in ["videoId", "url", "query", "expiresAt", "thumbnailUrl", "captions", "session", "durationSeconds"] {
            if played.get(key).is_some() {
                out.insert(key.into(), field(key));
            }
        }
        stream = Value::Object(out);
    }
    let came = row.attended_at.is_none() && !done && (!room_url.is_null() || !stream.is_null());
    let replay = if replays { json!({ "until": iso_ms(until) }) } else { Value::Null };
    let answer = json!({ "admitted": true, "positionSeconds": position, "canSeekAhead": replays, "roomUrl": room_url, "recordingNotice": recording_notice, "stream": stream, "ended": ended, "replay": replay });
    let opens = locked_to.is_none() || elsewhere.is_some();
    if !opens && !came {
        return Ok(kept(&ctx, answer));
    }
    let opened = if opens { Some(iso_ms(now)) } else { row.opened_at.clone() };
    let attended = if came { Some(iso_ms(now)) } else { row.attended_at.clone() };
    let saved = one(
        db,
        "UPDATE sites_webinar_registrants SET device_hash = $4, opened_at = $5, attended_at = $6, attendance_kept = true, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
        params![&place.sub_account_id, &place.account_id, &row.id, &device, opened.clone(), attended.clone()],
    )
    .await?;
    changed(&ctx, REGISTRANT_KIND, &row.id, Some((&json!({ "opened": locked_to.is_some(), "openedAt": row.opened_at, "attendedAt": row.attended_at }), row.version)), (&json!({ "opened": true, "openedAt": opened, "attendedAt": attended }), saved.and_then(|r| r.i64("version")).unwrap_or(0)));
    Ok(answer)
}

fn rooms_or_refuse(ctx: &Ctx) -> Result<Arc<dyn LiveRooms>, Error> {
    live_rooms(&ctx.services.seams()).ok_or_else(|| refuse(&[Problem::new("webinarId", "The live room service is not connected here, so a live session cannot start.")]))
}

async fn live_occurrence(ctx: &Ctx, db: &Db, place: &Place, input: &Value) -> Result<(ProjectRow, Value, i64), Error> {
    let project = webinar_project(ctx, db, place, text(input, "webinarId").unwrap_or(""), false).await?;
    let Some(session) = session_named(&project.settings, text(input, "sessionId").unwrap_or("")) else {
        return Err(refuse(&[Problem::new("sessionId", "This webinar has no such session.")]));
    };
    if text(&session, "mode") != Some("live") {
        return Err(refuse(&[Problem::new("sessionId", "This session plays a recording; only a live session has a room.")]));
    }
    let at = match text(input, "startsAt") {
        None => next_occurrence(&session, ctx.now() - duration_of(Some(&session)) * 60_000),
        Some(starts) => date_parse(starts),
    };
    let Some(at) = at else { return Err(refuse(&[Problem::new("startsAt", "This session has no date to come.")])) };
    if !is_occurrence(&session, at) {
        return Err(refuse(&[Problem::new("startsAt", "That is not when this session takes place: pick one of its dates.")]));
    }
    Ok((project, session, at))
}

fn room_out(room: &Room) -> Map<String, Value> {
    let mut out = Map::new();
    out.insert("roomId".into(), json!(room.id));
    out.insert("status".into(), json!(room.status));
    out.insert("recording".into(), json!(room.recording));
    out.insert("videoId".into(), json!(room.video_id));
    out
}

async fn start(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let (project, session, at) = live_occurrence(&ctx, db, &place, &input).await?;
    let session_id = text(&session, "id").unwrap_or("").to_owned();
    let host = acting_user(&ctx.tenant).unwrap_or_else(|| format!("{}:{}", ctx.tenant.principal.kind.as_str(), ctx.tenant.principal.id));
    let rooms = rooms_or_refuse(&ctx)?;
    let existing = load_room(db, &place, &project.id, &session_id, at, true).await?;
    if let Some(existing) = existing.as_ref().filter(|r| r.status == "live") {
        let mut out = room_out(existing);
        out.insert("joinToken".into(), json!(rooms.token(&existing.room, &format!("host:{host}"), None).await?));
        return Ok(kept(&ctx, Value::Object(out)));
    }
    if existing.as_ref().is_some_and(|r| r.status == "ended") {
        return Err(refuse(&[Problem::new("startsAt", "This occurrence already ended.")]));
    }
    let room = room_name(&project.id, &session_id, at);
    let record = input.get("record").and_then(Value::as_bool) == Some(true);
    let mut metadata = BTreeMap::new();
    metadata.insert("subAccountId".to_owned(), place.sub_account_id.clone());
    metadata.insert("kind".to_owned(), "sites-webinar".to_owned());
    let opened = async {
        rooms.create_room(&room, &metadata).await?;
        if record {
            rooms.recording(&room, true).await?;
        }
        Ok::<(), Error>(())
    }
    .await;
    if opened.is_err() {
        return Err(refuse(&[Problem::new("webinarId", "The live room service could not start the session; try again in a moment. No registrant was let in.")]));
    }
    let id = new_id();
    let started_at = iso_ms(ctx.now());
    let row = one(
        db,
        "INSERT INTO sites_webinar_rooms (sub_account_id, account_id, id, project_id, session_id, starts_at, room, status, recording, started_by_kind, started_by_id, started_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, 'live', $8, $9, $10, $11) RETURNING id, room, status, recording, video_id, version::text AS version",
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(id.as_str()),
            Param::from(project.id.as_str()),
            Param::from(session_id.as_str()),
            Param::from(iso_ms(at)),
            Param::from(room.as_str()),
            Param::from(record),
            Param::from(ctx.tenant.principal.kind.as_str()),
            Param::from(ctx.tenant.principal.id.as_str()),
            Param::from(started_at),
        ],
    )
    .await?;
    let Some(row) = row.as_ref().map(room_of) else { return Err(Error::other("a new webinar room came back empty")) };
    changed(&ctx, ROOM_KIND, &id, None, (&json!({ "projectId": project.id, "sessionId": session_id, "startsAt": iso_ms(at), "status": "live", "recording": row.recording }), 1));
    let mut out = room_out(&row);
    out.insert("joinToken".into(), json!(rooms.token(&room, &format!("host:{host}"), None).await?));
    Ok(Value::Object(out))
}

async fn end(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let (project, session, at) = live_occurrence(&ctx, db, &place, &input).await?;
    let session_id = text(&session, "id").unwrap_or("").to_owned();
    let Some(room) = load_room(db, &place, &project.id, &session_id, at, true).await? else { return Err(not_found().into()) };
    if room.status == "ended" {
        return Ok(kept(&ctx, Value::Object(room_out(&room))));
    }
    let rooms = rooms_or_refuse(&ctx)?;
    if room.recording {
        let _ = rooms.recording(&room.room, false).await;
    }
    rooms.close(&room.room).await?;
    let row = one(
        db,
        "UPDATE sites_webinar_rooms SET status = 'ended', ended_at = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING id, room, status, recording, video_id, version::text AS version",
        params![&place.sub_account_id, &place.account_id, &room.id, iso_ms(ctx.now())],
    )
    .await?;
    if room.recording {
        let zone = match session["recurrence"]["timeZone"].as_str() {
            Some(zone) => zone.to_owned(),
            None => place_zone(db, &place).await?,
        };
        let name = js::slice(&format!("{} ({})", project.name, date_of(at, &zone).as_str()), 0, Some(200));
        plan_keep(&ctx, db, &room.id, &name, 0.0, ctx.now()).await?;
    }
    let Some(row) = row.as_ref().map(room_of) else { return Err(Error::other("the webinar room vanished during the call")) };
    changed(&ctx, ROOM_KIND, &room.id, Some((&json!({ "status": "live" }), room.version)), (&json!({ "status": "ended" }), row.version));
    Ok(Value::Object(room_out(&row)))
}

async fn email(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let none = |reason: &str| Ok(kept(&ctx, json!({ "sent": false, "reason": reason })));
    let record_id = text(&input, "recordId");
    let Some(record_id) = record_id.filter(|_| text(&input, "recordKind") == Some(REGISTRANT_KIND)) else { return none("The event names no registrant.") };
    let Some(row) = one(db, &format!("{REGISTRANT} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3"), params![&place.sub_account_id, &place.account_id, record_id]).await?.as_ref().map(registrant_of) else {
        return none("The registration is gone.");
    };
    if ERASED_ADDRESS.is_match(&row.email) {
        return none("The registrant was erased.");
    }
    let project = require_project(db, &place, &row.project_id, &now_iso(&ctx), LoadOptions::default()).await.ok();
    let Some(project) = project.filter(|p| !p.live.is_null()) else { return none("The webinar is no longer published.") };
    let session = session_named(&project.settings, &row.session_id);
    let was = date_parse(&row.starts_at).unwrap_or(0);
    let at = time_now(session.as_ref(), was, ctx.now());
    let zone = session.as_ref().and_then(|s| s.get("recurrence")).and_then(|r| text(r, "timeZone")).unwrap_or("UTC").to_owned();
    let language = place_language(db, &place).await?;
    let country = place_country(db, &place).await?;
    let when = words::moment_said(language, at, &zone, country.as_deref());
    let say = |key: &str| words::words(language, key, &[("name", &project.name), ("when", &when)]);
    let pass = row.device_hash.as_ref().map(|held| Ok::<_, Error>(device_pass(&all.preview_key()?, &row.id, held))).transpose()?;
    let link = watch_url(&all, &project, &row.id)? + pass.as_deref().unwrap_or("");
    let type_ = text(&input, "type").unwrap_or("");
    let end = end_of(session.as_ref(), at);
    if ![REMINDER_DUE, MISSED].contains(&type_) && end <= ctx.now() {
        return none("The session is over.");
    }
    let (key, subject, opening) = if type_ == REGISTERED {
        ("confirmation".to_owned(), say("server.webinar.registeredSubject"), say("server.webinar.registered"))
    } else if type_ == REGISTERED_AGAIN {
        (format!("link-again:{}", text(&input, "eventId").unwrap_or("")), say("server.webinar.linkAgainSubject"), say("server.webinar.linkAgain"))
    } else if type_ == MOVED {
        let moved = one(
            db,
            "UPDATE sites_webinar_registrants r SET starts_at = $5, attended_at = NULL, attendance_kept = true, version = version + 1
              WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND starts_at = $4 AND starts_at <> $5
                AND NOT EXISTS (SELECT 1 FROM sites_webinar_registrants o WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.project_id = r.project_id AND o.session_id = r.session_id AND o.starts_at = $5 AND lower(o.email) = lower(r.email))
             RETURNING version::text AS version",
            params![&place.sub_account_id, &place.account_id, &row.id, iso_ms(was), iso_ms(at)],
        )
        .await?;
        let Some(moved) = moved else { return none("They know this time already.") };
        changed(&ctx, REGISTRANT_KIND, &row.id, Some((&json!({ "startsAt": iso_ms(was) }), row.version)), (&json!({ "startsAt": iso_ms(at) }), moved.i64("version").unwrap_or(0)));
        plan_reminders(&ctx, db, &row.id, at).await?;
        plan_over(&ctx, db, &row.id, end).await?;
        (format!("moved:{}", text(&input, "eventId").unwrap_or("")), say("server.webinar.movedSubject"), say("server.webinar.moved"))
    } else if type_ == MISSED {
        let replay = replay_of(&project.settings);
        if !replay.on || !replay.email || replay.until(end) <= ctx.now() {
            return none("The replay, or its email, is off.");
        }
        let video = match session.as_ref().and_then(|s| text(s, "mode")) {
            Some("live") => load_room(db, &place, &project.id, &row.session_id, at, false).await?.and_then(|r| r.video_id),
            _ => session.as_ref().and_then(|s| text(s, "recordingVideoId")).map(str::to_owned),
        };
        if !video_ready(&ctx, video.as_deref()).await? {
            return none("There is no replay to show.");
        }
        let last = words::long_day(language, &js::iso_date(replay.until(end) + offset_at(replay.until(end), &zone)), country.as_deref());
        (format!("missed:{}", iso_ms(at)), say("server.webinar.missedSubject"), words::words(language, "server.webinar.missed", &[("name", &project.name), ("day", &last)]))
    } else {
        plan_over(&ctx, db, &row.id, end).await?;
        let left = at - ctx.now();
        if left <= 0 {
            return none("The session has started.");
        }
        if at != was || !session.as_ref().is_some_and(|s| is_occurrence(s, at)) {
            return none("The session no longer takes place then.");
        }
        if left > 2 * 3_600_000 {
            ("reminder-day".to_owned(), say("server.webinar.tomorrowSubject"), say("server.webinar.tomorrow"))
        } else {
            ("reminder-hour".to_owned(), say("server.webinar.soonSubject"), say("server.webinar.soon"))
        }
    };
    let missed = type_ == MISSED;
    let watch = if missed { words::labelled(language, &say("server.webinar.replayAction"), &link) } else { words::words(language, "server.webinar.link", &[("link", &link)]) };
    let body = [opening, watch, say("server.webinar.linkNote")].join("\n\n");
    let mut send = Map::new();
    send.insert("to".into(), json!(row.email));
    if let Some(contact) = &row.contact_id {
        send.insert("contactId".into(), json!(contact));
    }
    send.insert("subject".into(), json!(subject));
    send.insert("text".into(), json!(body));
    send.insert("purpose".into(), json!("informational:webinars"));
    send.insert("system".into(), json!({ "lang": language, "action": { "label": say(if missed { "server.webinar.replayAction" } else { "server.webinar.action" }), "url": link } }));
    match ctx.tools().call_with("email.send", Value::Object(send), NestedCallOptions { key: Some(key), ..NestedCallOptions::default() }).await? {
        CallResult::Ok { .. } => Ok(json!({ "sent": true, "reason": null })),
        CallResult::Err(error) => Err(error.into()),
    }
}

async fn video_ready(ctx: &Ctx, video: Option<&str>) -> Result<bool, Error> {
    let Some(video) = video else { return Ok(false) };
    Ok(ctx.tools().call(VIDEO_GET, json!({ "id": video })).await?.data().and_then(|v| text(v, "status")) == Some("ready"))
}

async fn settle(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nothing = |reason: &str| Ok(kept(&ctx, json!({ "attendance": null, "reason": reason })));
    let Some(record_id) = text(&input, "recordId").filter(|_| text(&input, "recordKind") == Some(REGISTRANT_KIND)) else { return nothing("The event names no registrant.") };
    let found = one(db, &format!("{REGISTRANT} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3"), params![&place.sub_account_id, &place.account_id, record_id]).await?;
    let Some(row) = found.as_ref().map(registrant_of) else { return nothing("The registration is gone.") };
    let project = require_project(db, &place, &row.project_id, &now_iso(&ctx), LoadOptions::default()).await.ok();
    let Some(project) = project.filter(|p| !p.live.is_null()) else { return nothing("The webinar is no longer published.") };
    let session = session_named(&project.settings, &row.session_id);
    let Some(session) = session.as_ref() else { return nothing("The session was removed.") };
    let at = time_now(Some(session), date_parse(&row.starts_at).unwrap_or(0), ctx.now());
    let (end, now) = (end_of(Some(session), at), ctx.now());
    if now < end {
        plan_over(&ctx, db, &row.id, end).await?;
        return nothing("The session is not over yet.");
    }
    let room = if text(session, "mode") == Some("live") { load_room(db, &place, &project.id, &row.session_id, at, false).await? } else { None };
    let waits = !over(Some(session), at, now);
    if !held(Some(session), at, room.as_ref(), now) {
        if !waits {
            return nothing("The session never took place.");
        }
        plan_over(&ctx, db, &row.id, now + KEEP_EVERY_MS).await?;
        return nothing("The host has not ended the session yet.");
    }
    let attended = row.attended_at.is_some();
    if !attended && waits && replay_of(&project.settings).on && room.as_ref().is_some_and(|r| r.recording) && !video_ready(&ctx, room.as_ref().and_then(|r| r.video_id.as_deref())).await? {
        plan_over(&ctx, db, &row.id, now + KEEP_EVERY_MS).await?;
        return nothing("The replay is not ready yet.");
    }
    let data = json!({ "webinarId": project.id, "sessionId": row.session_id, "startsAt": iso_ms(at), "contactId": row.contact_id });
    ctx.activity.event(registrant_event(if attended { ATTENDED } else { MISSED }, &row.id, data));
    Ok(json!({ "attendance": if attended { "attended" } else { "missed" }, "reason": null }))
}

async fn keep(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let nothing = |skipped: &str| Ok(kept(&ctx, json!({ "videoId": null, "skipped": skipped })));
    {
        let db = db_of(&ctx)?;
        if !take_due(db, text(&input, "eventId").unwrap_or("")).await? {
            return nothing("Not due, or taken already.");
        }
    }
    let data = input.get("data").cloned().unwrap_or(Value::Null);
    let room_id = text(&data, "roomId").map(str::to_owned);
    let name = text(&data, "name").unwrap_or("Webinar recording").to_owned();
    let tries = data.get("tries").and_then(Value::as_f64).unwrap_or(0.0);
    let Some(room_id) = room_id else { return nothing("The event names no room.") };
    let room = {
        let db = db_of(&ctx)?;
        one(db, &format!("{ROOM} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3"), params![&place.sub_account_id, &place.account_id, &room_id]).await?.as_ref().map(room_of)
    };
    let Some(room) = room.filter(|r| r.status == "ended" && r.recording) else { return nothing("The room is not a recorded one that ended.") };
    if room.video_id.is_some() {
        return nothing("Its recording is kept already.");
    }
    let last = tries + 1.0 >= KEEP_TRIES;
    if !last {
        plan_keep(&ctx, db_of(&ctx)?, &room.id, &name, tries + 1.0, ctx.now() + KEEP_EVERY_MS).await?;
    }
    let ask = json!({ "room": room.room, "name": name });
    let imported = ctx
        .services
        .outside(
            Box::new(move |caller| {
                Box::pin(async move {
                    Ok(match caller.call(IMPORT_RECORDING, ask).await? {
                        CallResult::Ok { data, .. } => json!({ "ok": true, "data": data }),
                        CallResult::Err(_) => json!({ "ok": false }),
                    })
                })
            }),
            Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::KeptAnswers) }),
        )
        .await?;
    let db = db_of(&ctx)?;
    let video_id = if imported.get("ok") == Some(&json!(true)) { imported.get("data").and_then(|d| d.get("video")).and_then(|v| text(v, "id")).map(str::to_owned) } else { None };
    let Some(video_id) = video_id else {
        return nothing(if last { "The room service wrote no recording; asked for the last time." } else { "The recording is not written yet; asked again in a few minutes." });
    };
    let row = one(
        db,
        "UPDATE sites_webinar_rooms SET video_id = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND video_id IS NULL RETURNING id, room, status, recording, video_id, version::text AS version",
        params![&place.sub_account_id, &place.account_id, &room.id, &video_id],
    )
    .await?;
    let Some(row) = row.as_ref().map(room_of) else { return nothing("Its recording is kept already.") };
    changed(&ctx, ROOM_KIND, &room.id, Some((&json!({ "status": "ended", "videoId": null }), room.version)), (&json!({ "status": "ended", "videoId": video_id }), row.version));
    Ok(json!({ "videoId": video_id, "skipped": null }))
}

fn webinar_named(input: &Value) -> String {
    let token = bare_token(text(input, "token").unwrap_or(""));
    webinar_of_token(token).unwrap_or_else(|| token.to_owned())
}

fn webinar_visitor(token: fn(&Value) -> String, may_call: Vec<&'static str>) -> VisitorEntry {
    VisitorEntry {
        turnstile: false,
        token: Arc::new(move |input: &Value| Some(PublicToken { kind: WEBINAR_TOKEN.to_owned(), value: token(input) })),
        host: false,
        portal_host: false,
        form_on: None,
        may_call,
        own_object: false,
        proves: None,
        allowed_hosts: Some(Arc::new(|_input: Value, ctx: Ctx| {
            Box::pin(async move {
                let all = deps(&ctx)?;
                visitor_hosts(db_of(&ctx)?, &place_of(&ctx.tenant)?, &all.sites_domain, &all.form_base, false, false).await
            })
        })),
    }
}

fn occurrence(extra: Option<(&'static str, Schema)>) -> Schema {
    let mut fields = vec![("webinarId", ID.clone()), ("sessionId", ID.clone()), ("startsAt", instant().optional())];
    fields.extend(extra);
    z::object(fields)
}

fn room_out_schema() -> Schema {
    z::object([("roomId", ID.clone()), ("status", z::enumeration(&["live", "ended"])), ("recording", z::boolean()), ("videoId", ID.clone().nullable())])
}

pub fn tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "sites.webinars.create",
            title: "Create a webinar",
            description: "Creates a webinar as an unpublished draft in the Brand's styles: a project with registration, confirmation and watch pages, and its sessions, each starting once (startsAt) or repeating by a rule (recurrence: an iCalendar RRULE such as FREQ=WEEKLY;BYDAY=TU, a local time such as 18:00 and a named time zone), run live in the live room or played from a course video (mode recording, recordingVideoId). Change the pages with sites.pages.*, the sessions with sites.webinars.sessions.update, and publish with sites.projects.publish.",
            input: z::object([("name", z::string().trim().min(1).max(255.0)), ("sessions", z::array(session_in_schema()).max(50).optional())]),
            output: z::object([("project", project()), ("webinarId", ID.clone()), ("sessions", z::array(session_out_schema())), ("replay", replay_schema()), ("registrants", z::number().int())]),
            tables: vec!["sites_projects", "sites_versions"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::Create },
            includes: vec!["brands.theme.get", VIDEO_GET],
            examples: vec![json!({ "name": "Growth clinic", "sessions": [{ "startsAt": null, "recurrence": { "rule": "FREQ=WEEKLY;BYDAY=TU", "timeZone": "Europe/Paris", "startsAt": "18:00" }, "mode": "live" }] })],
            handler: handler(create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.webinars.get",
            title: "Read a webinar",
            description: "A webinar: its sessions (one-off or repeating, live or a recording), its replay (whether registrants can watch it after the session, for how many days, and whether those who missed it are emailed it) and how many people registered.",
            input: z::object([("webinarId", ID.clone())]),
            output: webinar_out_schema(),
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            examples: vec![json!({ "webinarId": EXAMPLE_ID })],
            handler: handler(get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.webinars.registrants.list",
            title: "List a webinar's registrants",
            description: "A webinar's registrants, newest first, or one session's: each with the occurrence they registered for, their Contact and email, when they registered, whether they opened their watch link, and whether they attended (they were let in while it was on) or missed it (it took place without them); attendance lists only the ones who did either, and counts says how many. They follow the caller's Record visibility: one whose Contact the Role does not show is left out, and an email the Role hides stays hidden (null), as does an erased registrant's.",
            input: z::object([("webinarId", ID.clone()), ("sessionId", ID.clone().optional()), ("attendance", z::enumeration(&["attended", "missed"]).optional()), ("cursor", z::string().optional()), ("limit", z::coerce_number().int().min(1.0).max(200.0).optional())]),
            output: z::object([
                (
                    "registrants",
                    z::array(z::object([
                        ("id", ID.clone()),
                        ("sessionId", ID.clone()),
                        ("startsAt", instant()),
                        ("contactId", ID.clone().nullable()),
                        ("email", z::string().nullable()),
                        ("registeredAt", instant()),
                        ("openedAt", instant().nullable()),
                        ("attendedAt", instant().nullable()),
                        ("attendance", z::enumeration(&["registered", "attended", "missed"])),
                    ])),
                ),
                ("counts", z::object([("all", z::number().int()), ("attended", z::number().int()), ("missed", z::number().int())])),
                ("cursor", z::string().nullable()),
            ]),
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            examples: vec![json!({ "webinarId": EXAMPLE_ID })],
            handler: handler(registrants),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.webinars.sessions.update",
            title: "Change a webinar's sessions",
            description: "Sets a webinar's sessions, at once: each starts once (startsAt) or repeats by a rule (recurrence: rule, timeZone, local startsAt), runs live or plays a course video (recordingVideoId), and keeps its id when named. People registered for a session keep their seat and link: when it moves before it has taken place, each is emailed the new time once, and their reminders follow.",
            input: z::object([("webinarId", ID.clone()), ("sessions", z::array(session_in_schema()).max(50))]),
            output: webinar_out_schema(),
            tables: vec!["sites_projects"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::Edit },
            includes: vec![VIDEO_GET],
            examples: vec![json!({ "webinarId": EXAMPLE_ID, "sessions": [{ "startsAt": "2026-12-01T17:00:00.000Z", "mode": "live" }] })],
            handler: handler(update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.webinars.replay.update",
            title: "Change a webinar's replay",
            description: "Whether a webinar's registrants can watch it again after each session, on their own watch link (on), for how many days from its end (days), and whether the ones who missed it are emailed the replay once it is ready (email). A live session has a replay only when its host recorded it.",
            input: z::object([("webinarId", ID.clone()), ("on", z::boolean().optional()), ("days", z::number().int().min(1.0).max(365.0).optional()), ("email", z::boolean().optional())]),
            output: webinar_out_schema(),
            tables: vec!["sites_projects"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::Edit },
            examples: vec![json!({ "webinarId": EXAMPLE_ID, "days": 14 }), json!({ "webinarId": EXAMPLE_ID, "on": false })],
            handler: handler(update_replay),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.webinars.register",
            title: "Register for a webinar",
            description: "A visitor on a published webinar registers for one occurrence of one session (startsAt, an occurrence of that session yet to end): the Contact is added or matched by email and tagged with the webinar, the registration is recorded, and a confirmation with the personal watch link (watchUrl) is emailed, with reminders a day and an hour before. Registering again for the same occurrence with an address already registered answers the same registration with no link (watchUrl null): the registrant's own link is emailed again, to that address alone, at most three times an hour.",
            input: z::object([
                ("webinarId", ID.clone()),
                ("sessionId", ID.clone()),
                ("startsAt", instant()),
                ("email", z::string().trim().min(3).max(320.0)),
                ("firstName", z::string().trim().max(100.0).optional()),
                ("lastName", z::string().trim().max(100.0).optional()),
            ]),
            output: z::object([("registrantId", ID.clone()), ("contactId", z::null()), ("watchUrl", z::string().nullable())]),
            tables: vec!["sites_webinar_registrants", "engine.scheduled_event"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::None { none: "A registration stays.", leaves: vec![REGISTRANT_KIND] },
            permission: Permission { module: MODULE, action: RoleAction::Create },
            principals: vec![PrincipalKind::Visitor],
            attempt_limits: std::iter::once(link_again()).chain(VISITOR_SENDS.iter().cloned()).collect(),
            visitor: Some(webinar_visitor(|input| text(input, "webinarId").unwrap_or("").to_owned(), vec!["contacts.upsert"])),
            examples: vec![json!({ "webinarId": EXAMPLE_ID, "sessionId": EXAMPLE_ID, "startsAt": "2026-12-01T17:00:00.000Z", "email": "ada@example.com" })],
            handler: handler(register),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.webinars.watch",
            title: "Open a webinar watch link",
            description: "The watch page, opened from a registrant's personal link, the one emailed to them (its token), on a device (deviceToken, which the page keeps): the first device to open the link is the registrant's, and any other is refused until a link emailed since (a reminder, or sites.webinars.links.send) opens on it, which moves the seat there. A live session's room opens 10 minutes before its start, once its host has started it (roomUrl, a room token minted for this visit); once its host has started it recording, the page says so before and during the session (recordingNotice); a recording plays as if live once its start has come (stream, a signed link minted for this visit that lasts until the broadcast's end), from the minute the visitor joins (positionSeconds), never ahead. Two hours after the occurrence's scheduled end the link opens neither, even if its host never ended the room (ended).",
            input: z::object([("token", bearer_text(z::string().max(200.0))), ("deviceToken", bearer_text(z::string().min(8).max(200.0)))]),
            output: z::object([
                ("admitted", z::boolean()),
                ("positionSeconds", z::number()),
                ("canSeekAhead", z::boolean()),
                ("roomUrl", z::string().nullable()),
                ("recordingNotice", z::boolean()),
                ("stream", watch_stream().nullable()),
                ("ended", z::boolean()),
                ("replay", z::object([("until", instant())]).nullable()),
            ]),
            tables: vec!["sites_webinar_registrants"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A watch link stays with the device that opened it."),
            permission: Permission { module: MODULE, action: RoleAction::View },
            principals: vec![PrincipalKind::Visitor],
            includes: vec![VIDEO_REPLAY],
            visitor: Some(webinar_visitor(webinar_named, vec![VIDEO_REPLAY])),
            examples: vec![json!({ "token": format!("{}{}", "0".repeat(32), "A".repeat(43)), "deviceToken": "device-token-1" })],
            handler: handler(watch),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.webinars.links.send",
            title: "Email a webinar watch link again",
            description: "The watch page's way on for someone whose link (token) was first opened on another device: emails the link again to the address the registration holds, to that address alone, at most three times an hour. The link in that email opens on the device it is next opened on, which is the registrant's from then on.",
            input: z::object([("token", bearer_text(z::string().max(200.0)))]),
            output: z::object([("requested", z::boolean())]),
            tables: vec!["sites_webinar_registrants"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("An email that went cannot be called back."),
            permission: Permission { module: MODULE, action: RoleAction::View },
            principals: vec![PrincipalKind::Visitor],
            attempt_limits: std::iter::once(link_again()).chain(VISITOR_SENDS.iter().cloned()).collect(),
            visitor: Some(webinar_visitor(webinar_named, vec![])),
            examples: vec![json!({ "token": format!("{}{}", "0".repeat(32), "A".repeat(43)) })],
            handler: handler(send_link),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.webinars.live.start",
            title: "Go live in a webinar",
            description: "A host starts one occurrence of a live session (startsAt; without it, the one under way or the next) in the live room service, recording it or not, and gets their own token for the room; registrants on the watch page join from 10 minutes before its start. Starting one already live answers that room. A start the room service refuses fails with a plain error, and no registrant is let in.",
            input: occurrence(Some(("record", z::boolean().optional()))),
            output: room_out_schema().extend([("joinToken", z::string())]),
            tables: vec!["sites_webinar_rooms"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("End the room with sites.webinars.live.end."),
            not_shown_once: vec!["joinToken"],
            permission: Permission { module: MODULE, action: RoleAction::Edit },
            examples: vec![json!({ "webinarId": EXAMPLE_ID, "sessionId": EXAMPLE_ID, "record": true }), json!({ "webinarId": EXAMPLE_ID, "sessionId": EXAMPLE_ID, "startsAt": "2026-12-01T17:00:00.000Z" })],
            handler: handler(start),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.webinars.live.end",
            title: "End a webinar's live room",
            description: "A host ends one live occurrence (startsAt; without it, the one under way or the next): its room closes for everyone in it. A recorded room's recording becomes a course video (videoId) once the room service has written it (sites.webinars.recordings.keep, moments later), processed like an upload, which a later session can play as a recording. Ending one already ended changes nothing.",
            input: occurrence(None),
            output: room_out_schema(),
            tables: vec!["sites_webinar_rooms", "engine.scheduled_event"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A room that closed cannot open again; start another occurrence."),
            permission: Permission { module: MODULE, action: RoleAction::Edit },
            examples: vec![json!({ "webinarId": EXAMPLE_ID, "sessionId": EXAMPLE_ID })],
            handler: handler(end),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.webinars.email",
            title: "Email a webinar's registrant",
            description: "The platform's own job: emails a registrant their confirmation when they register, their link again when someone registers again with their address, the new time once when their session moves, a reminder a day and an hour before their session, and the replay once they missed it (unless the webinar turned that off, or has no replay), each with their personal watch link, to the registration's own address, as the Sub-account. It reads the registration and the webinar itself, never anything from the event, and sends nothing for a webinar no longer published, a reminder for a session already started or a link again for one already over.",
            input: event_job_input(),
            output: z::object([("sent", z::boolean()), ("reason", z::string().nullable())]),
            tables: vec!["email_messages", "sites_webinar_registrants"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("An email that went cannot be called back."),
            permission: Permission { module: MODULE, action: RoleAction::View },
            principals: vec![PrincipalKind::System],
            on_events: vec![REGISTERED, REGISTERED_AGAIN, REMINDER_DUE, MOVED, MISSED],
            when_paused: Some(WhenPaused::Hold),
            platform_calls: vec!["email.send", VIDEO_GET],
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": REGISTERED, "recordKind": REGISTRANT_KIND, "recordId": EXAMPLE_ID })],
            handler: handler(email),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.webinars.attendance.settle",
            title: "Settle who attended a webinar",
            description: "The platform's own job, once a registrant's session is over: says whether they attended or missed it (sites.webinar.attended or sites.webinar.missed, which start Workflows). Where the replay is on, those who missed a recorded live session are told once its recording can be watched, two hours after the session at the latest. A live session its host never started was missed by nobody.",
            input: event_job_input(),
            output: z::object([("attendance", z::enumeration(&["attended", "missed"]).nullable()), ("reason", z::string().nullable())]),
            tables: vec!["engine.scheduled_event"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("What Workflows and emails did about it stays."),
            permission: Permission { module: MODULE, action: RoleAction::View },
            principals: vec![PrincipalKind::System],
            on_events: vec![SESSION_OVER],
            when_paused: Some(WhenPaused::Hold),
            platform_calls: vec![VIDEO_GET],
            examples: vec![json!({ "eventId": EXAMPLE_ID, "type": SESSION_OVER, "recordKind": REGISTRANT_KIND, "recordId": EXAMPLE_ID })],
            handler: handler(settle),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: KEEP_TOOL,
            title: "Keep a webinar room's recording",
            description: "The platform's own job, once a recorded webinar room ended: has its recording kept as a course video (memberships.videos.import-recording, as a call of its own, holding no database connection here while the room service writes the file), processed like an upload, and names it on the room. A file not written yet is asked for again, a few minutes apart, for about an hour.",
            input: due_event(),
            output: z::object([("videoId", ID.clone().nullable()), ("skipped", z::string().nullable())]),
            tables: vec!["sites_webinar_rooms", "engine.scheduled_event"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("The video stays; send it to the trash with memberships.videos.delete."),
            principals: vec![PrincipalKind::System],
            permission: Permission { module: MODULE, action: RoleAction::Edit },
            examples: vec![json!({
                "eventId": EXAMPLE_ID,
                "type": KEEP_DUE,
                "recordKind": ROOM_KIND,
                "recordId": EXAMPLE_ID,
                "data": { "roomId": EXAMPLE_ID, "name": "Spring webinar (2026-11-09)", "tries": 0 },
                "activityId": null,
                "occurredAt": "2026-11-09T09:00:00.000Z",
            })],
            handler: handler(keep),
            ..Tool::default()
        }),
    ]
}

pub fn wire(module: Module) -> Module {
    module.tools(tools())
}
