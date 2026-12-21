// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, NestedCallOptions, kept};
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode};
use madops_base::event_jobs::event_job_input;
use madops_base::record::kinds::standard_values;
use madops_base::record::{EXAMPLE_ID, PRINCIPALS, Place, db_of, forbidden, hold_records, lock_key, not_found, one, place_of, record_tool, text};
use madops_base::seams::engine::{ScheduledEventInput, due_event, schedule_event, take_due};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z;
use madops_base::z::Schema;
use serde_json::{Value, json};

use super::assessments::{latest_attempt, latest_attempt_schema};
use super::certificates::issue_certificate;
use super::common::{ID, MEMBER, instant, require_contacts};
use super::entitlements::ENTITLEMENT_GRANTED;
use super::portal::{business_name, member_part};
use crate::access::{held_member_here, member_here, opened_for, opens};
use crate::courses::{LESSON_KINDS, LessonStates, MemberProgress, Outline, course_data, lesson_data, lesson_states, outline_of, plain_question, progress_of};
use crate::members::{is_member, live_member, member_row};
use crate::pages::{PAGE_LINK, published_page_link};
use crate::points::{AwardOptions, Moment, award, award_by_rule};
use crate::portal::{PORTAL_URL_CALLS, portal_action, portal_url};
use crate::progress::{LessonPlace, ProgressWrite, log_progress, put_progress, start_lesson, take_progress};
use crate::store::{Find, ListOptions, MEMBERSHIPS, ObjectRow, find_object, list_objects, member_data};
use crate::util::{at, event, iso, iso_value};

pub const COURSE_COMPLETED: &str = "memberships.course.completed";
pub const LESSON_COMPLETED: &str = "memberships.lesson.completed";
pub const MODULE_COMPLETED: &str = "memberships.module.completed";
const COURSE_COMPLETION: &str = "memberships.course-completion";
const LESSONS_OPENING: &str = "memberships.lessons.opening";
const LESSONS_TELL_TOOL: &str = "memberships.lessons.tell";
const LESSONS_PURPOSE: &str = "informational:portal-lessons";

fn lesson_progress_schema() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("moduleId", ID.clone()),
        ("name", z::string()),
        ("kind", z::enumeration(&LESSON_KINDS)),
        ("open", z::boolean()),
        ("opensAt", instant().nullable()),
        ("waitingFor", z::string().nullable()),
        ("completedAt", instant().nullable()),
    ])
}

fn course_progress_schema() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("name", z::string()),
        ("lessons", z::number().int()),
        ("completed", z::number().int()),
        ("completedAt", instant().nullable()),
        ("modules", z::array(z::object([("id", ID.clone()), ("name", z::string()), ("lessons", z::array(lesson_progress_schema()))]))),
    ])
}

async fn course_of_lesson(db: &Db, place: &Place, lesson: &ObjectRow) -> Result<Option<ObjectRow>, Error> {
    let Some(module) = find_object(db, place, "module", lesson.parent_id.as_deref().unwrap_or(""), Find::default()).await? else { return Ok(None) };
    find_object(db, place, "course", module.parent_id.as_deref().unwrap_or(""), Find::default()).await
}

async fn plan_next_opening(ctx: &Ctx, db: &Db, place: &Place, contact_id: &str, course_id: &str) -> Result<(), Error> {
    let Ok(reached) = course_for_member(ctx, db, place, contact_id, course_id).await else { return Ok(()) };
    let now = ctx.now();
    let next = reached.states.0.iter().filter_map(|(_, s)| s.opens_at.filter(|at| !s.open && *at > now)).min();
    let Some(next) = next else { return Ok(()) };
    let mut due = ScheduledEventInput::new(format!("{LESSONS_OPENING}:{contact_id}:{course_id}"), LESSONS_OPENING, next);
    due.record_kind = Some("contact".to_owned());
    due.record_id = Some(contact_id.to_owned());
    due.data = Some(madops_base::record::json_object(&json!({ "courseId": course_id, "plannedAt": iso(now) })));
    due.now = Some(now);
    due.tool = Some(LESSONS_TELL_TOOL.to_owned());
    schedule_event(db, &due).await?;
    Ok(())
}

pub struct Reached {
    pub course: ObjectRow,
    pub outline: Outline,
    pub progress: MemberProgress,
    pub states: LessonStates,
}

pub struct OpenedLesson {
    pub lesson: ObjectRow,
    pub course: ObjectRow,
    pub outline: Outline,
    pub progress: MemberProgress,
    pub states: LessonStates,
}

pub async fn course_for_member(ctx: &Ctx, db: &Db, place: &Place, contact_id: &str, course_id: &str) -> Result<Reached, Error> {
    let at_ms = ctx.now();
    let course = find_object(db, place, "course", course_id, Find::default()).await?;
    let Some(course) = course.filter(|c| c.status == "published") else { return Err(not_found().into()) };
    let opened = opened_for(db, place, contact_id, at_ms).await?;
    if !opens(&opened, "course", &course.id) {
        return Err(not_found().into());
    }
    let outline = outline_of(db, place, course.clone()).await?;
    let progress = progress_of(db, place, contact_id, std::slice::from_ref(&course.id)).await?;
    let states = lesson_states(&outline, &progress, at_ms, opened.since.get(&course.id).copied());
    Ok(Reached { course, outline, progress, states })
}

pub async fn open_lesson(ctx: &Ctx, db: &Db, place: &Place, contact_id: &str, lesson_id: &str) -> Result<OpenedLesson, Error> {
    let Some(lesson) = find_object(db, place, "lesson", lesson_id, Find::default()).await? else { return Err(not_found().into()) };
    let Some(course) = course_of_lesson(db, place, &lesson).await? else { return Err(not_found().into()) };
    let reached = course_for_member(ctx, db, place, contact_id, &course.id).await?;
    let state = reached.states.get(&lesson.id);
    if !state.is_some_and(|s| s.open) {
        let waiting = state.and_then(|s| s.waiting_for.clone()).unwrap_or_else(|| "is not open yet".to_owned());
        return Err(forbidden(format!("\"{}\" is locked: it {waiting}.", lesson.name), None).into());
    }
    Ok(OpenedLesson { lesson, course: reached.course, outline: reached.outline, progress: reached.progress, states: reached.states })
}

async fn course_completed_at(db: &Db, place: &Place, contact_id: &str, course_id: &str) -> Result<Option<i64>, Error> {
    let row = one(
        db,
        "SELECT completed_at FROM membership_completions WHERE sub_account_id = $1 AND account_id = $2 AND contact_id = $3 AND course_id = $4",
        &[text(&place.sub_account_id), text(&place.account_id), text(contact_id), text(course_id)],
    )
    .await?;
    Ok(row.and_then(|r| r.ms("completed_at")))
}

fn progress_out(outline: &Outline, states: &LessonStates, progress: &MemberProgress, completed_at: Option<i64>) -> Value {
    let modules: Vec<Value> = outline
        .modules
        .iter()
        .map(|m| {
            let lessons: Vec<Value> = outline
                .lessons
                .iter()
                .filter(|l| l.parent_id.as_deref() == Some(m.id.as_str()))
                .map(|l| {
                    let s = states.get(&l.id);
                    json!({
                        "id": l.id,
                        "moduleId": m.id,
                        "name": l.name,
                        "kind": lesson_data(l)["kind"],
                        "open": s.is_some_and(|s| s.open),
                        "opensAt": iso_value(s.and_then(|s| s.opens_at)),
                        "waitingFor": s.and_then(|s| s.waiting_for.clone()),
                        "completedAt": iso_value(progress.completed.get(&l.id).copied()),
                    })
                })
                .collect();
            json!({ "id": m.id, "name": m.name, "lessons": lessons })
        })
        .collect();
    json!({
        "id": outline.course.id,
        "name": outline.course.name,
        "lessons": outline.lessons.len(),
        "completed": outline.lessons.iter().filter(|l| progress.completed.contains_key(&l.id)).count(),
        "completedAt": iso_value(completed_at),
        "modules": modules,
    })
}

pub fn lesson_place(lesson: &ObjectRow, outline: &Outline) -> LessonPlace {
    LessonPlace { lesson_id: lesson.id.clone(), module_id: lesson.parent_id.clone().unwrap_or_default(), course_id: outline.course.id.clone() }
}

pub struct Completed {
    pub changed: bool,
    pub course_completed: bool,
}

pub async fn complete_lesson(ctx: &Ctx, db: &Db, place: &Place, contact_id: &str, lesson: &ObjectRow, outline: &Outline) -> Result<Completed, Error> {
    let at_ms = ctx.now();
    let course_id = outline.course.id.clone();
    let taken = take_progress(ctx, db, place, contact_id, &lesson_place(lesson, outline)).await?;
    let before = taken.before.clone();
    if before.as_ref().is_some_and(|b| b.completed_at.is_some()) {
        return Ok(Completed { changed: false, course_completed: false });
    }
    let after = put_progress(
        db,
        place,
        contact_id,
        &lesson.id,
        &course_id,
        at_ms,
        ProgressWrite {
            started_at: taken.started_at,
            completed_at: Some(at_ms),
            position_seconds: before.as_ref().map_or(0, |b| b.position_seconds),
            unlocked_early_at: before.as_ref().and_then(|b| b.unlocked_early_at),
        },
    )
    .await?;
    log_progress(ctx, before.as_ref(), &after);
    taken.raise_started(ctx);
    let on = Some(("contact", contact_id));
    event(ctx, LESSON_COMPLETED, on, json!({ "contactId": contact_id, "courseId": course_id, "lessonId": lesson.id }));
    award(ctx, db, place, contact_id, "lesson-completed", &lesson.id, AwardOptions::default()).await?;
    lock_key(db, &[COURSE_COMPLETION, &place.sub_account_id, contact_id, &course_id]).await?;
    let progress = progress_of(db, place, contact_id, std::slice::from_ref(&course_id)).await?;
    let module_id = lesson.parent_id.clone();
    let in_module: Vec<&ObjectRow> = outline.lessons.iter().filter(|l| l.parent_id == module_id).collect();
    if let Some(module_id) = &module_id {
        if !in_module.is_empty() && in_module.iter().all(|l| progress.completed.contains_key(&l.id)) {
            event(ctx, MODULE_COMPLETED, on, json!({ "contactId": contact_id, "courseId": course_id, "moduleId": module_id }));
        }
    }
    let all = outline.lessons.iter().all(|l| progress.completed.contains_key(&l.id));
    let mut course_completed = false;
    if all {
        let made = one(
            db,
            "INSERT INTO membership_completions (sub_account_id, account_id, contact_id, course_id, completed_at) VALUES ($1, $2, $3, $4, $5)\n       ON CONFLICT DO NOTHING RETURNING course_id",
            &[text(&place.sub_account_id), text(&place.account_id), text(contact_id), text(&course_id), at(at_ms)],
        )
        .await?;
        if made.is_some() {
            course_completed = true;
            event(ctx, COURSE_COMPLETED, on, json!({ "contactId": contact_id, "courseId": course_id }));
            award_by_rule(ctx, db, place, contact_id, Moment::CourseCompleted(course_id.clone())).await?;
            let template = match course_data(&outline.course)["certificateTemplateId"].as_str() {
                None => None,
                Some(id) => find_object(db, place, "certificate-template", id, Find::default()).await?,
            };
            if let Some(template) = template {
                match issue_certificate(ctx, db, place, &template, contact_id, "course", Some(&course_id)).await {
                    Ok(_) => {}
                    Err(Error::Tool(error)) if error.code == ErrorCode::InvalidInput => {}
                    Err(error) => return Err(error),
                }
            }
        }
    }
    Ok(Completed { changed: true, course_completed })
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    member_part(db, &place, "courses").await?;
    let contact_id = held_member_here(&ctx, db, &place, &[]).await?;
    let OpenedLesson { lesson, outline, .. } = open_lesson(&ctx, db, &place, &contact_id, input["lessonId"].as_str().unwrap_or("")).await?;
    let complete = input.get("videoEnded") == Some(&Value::Bool(true)) || input.get("completed") == Some(&Value::Bool(true));
    let mut changed = false;
    let mut course_completed = false;
    if complete {
        let done = complete_lesson(&ctx, db, &place, &contact_id, &lesson, &outline).await?;
        changed = done.changed;
        course_completed = done.course_completed;
    } else {
        let taken = take_progress(&ctx, db, &place, &contact_id, &lesson_place(&lesson, &outline)).await?;
        let before = taken.before.clone();
        let position = input.get("positionSeconds").and_then(Value::as_i64).unwrap_or_else(|| before.as_ref().map_or(0, |b| b.position_seconds));
        let completed_at = if input.get("completed") == Some(&Value::Bool(false)) { None } else { before.as_ref().and_then(|b| b.completed_at) };
        let same = before.as_ref().is_some_and(|b| b.position_seconds == position && b.completed_at.is_none() == completed_at.is_none());
        if taken.starts || (!same && (before.is_some() || position != 0 || completed_at.is_some())) {
            let after = put_progress(
                db,
                &place,
                &contact_id,
                &lesson.id,
                &outline.course.id,
                ctx.now(),
                ProgressWrite { started_at: taken.started_at, completed_at, position_seconds: position, unlocked_early_at: before.as_ref().and_then(|b| b.unlocked_early_at) },
            )
            .await?;
            log_progress(&ctx, before.as_ref(), &after);
            taken.raise_started(&ctx);
            changed = true;
        }
    }
    let progress = progress_of(db, &place, &contact_id, std::slice::from_ref(&outline.course.id)).await?;
    let opened = opened_for(db, &place, &contact_id, ctx.now()).await?;
    let states = lesson_states(&outline, &progress, ctx.now(), opened.since.get(&outline.course.id).copied());
    let after_index = outline.lessons.iter().position(|l| l.id == lesson.id).map_or(0, |i| i + 1);
    let auto = course_data(&outline.course)["autoAdvance"].as_bool().unwrap_or(false);
    let next = if auto { outline.lessons[after_index..].iter().find(|l| states.get(&l.id).is_some_and(|s| s.open)) } else { None };
    let out = json!({
        "lessonId": lesson.id,
        "completed": progress.completed.contains_key(&lesson.id),
        "courseCompleted": course_completed,
        "progress": { "completed": outline.lessons.iter().filter(|l| progress.completed.contains_key(&l.id)).count(), "lessons": outline.lessons.len() },
        "nextLessonId": next.map(|l| l.id.clone()),
    });
    Ok(if changed { out } else { kept(&ctx, out) })
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let at_ms = ctx.now();
    let member = ctx.tenant.principal.kind == PrincipalKind::Member;
    let asked = input.get("contactId").and_then(Value::as_str).map(str::to_owned);
    let contact_id = if member {
        member_part(db, &place, "courses").await?;
        let me = member_here(&ctx, db, &place).await?;
        if asked.as_ref().is_some_and(|a| *a != me) {
            return Err(not_found().into());
        }
        me
    } else {
        let Some(asked) = asked else { return Err(not_found().into()) };
        require_contacts(&ctx, db, &place, std::slice::from_ref(&asked)).await?;
        live_member(db, &place, &asked, false).await?;
        asked
    };
    let opened = opened_for(db, &place, &contact_id, at_ms).await?;
    let course_id = input.get("courseId").and_then(Value::as_str);
    let courses: Vec<ObjectRow> = match course_id {
        Some(id) => {
            let course = find_object(db, &place, "course", id, Find::default()).await?;
            match course {
                Some(c) if !(member && (c.status != "published" || !opens(&opened, "course", &c.id))) => vec![c],
                _ => return Err(not_found().into()),
            }
        }
        None => {
            let all = list_objects(db, &place, "course", ListOptions::default()).await?;
            let ids: Vec<String> = all.iter().map(|c| c.id.clone()).collect();
            let with_progress = progress_of(db, &place, &contact_id, &ids).await?.completed.len();
            all.into_iter().filter(|c| if member { c.status == "published" && opens(&opened, "course", &c.id) } else { opens(&opened, "course", &c.id) || with_progress > 0 }).collect()
        }
    };
    let mut out = Vec::new();
    for course in courses {
        let course_key = course.id.clone();
        let outline = outline_of(db, &place, course).await?;
        let progress = progress_of(db, &place, &contact_id, std::slice::from_ref(&course_key)).await?;
        if !member && course_id.is_none() && !opens(&opened, "course", &course_key) && !outline.lessons.iter().any(|l| progress.completed.contains_key(&l.id)) {
            continue;
        }
        let states = lesson_states(&outline, &progress, at_ms, opened.since.get(&course_key).copied());
        let completed_at = course_completed_at(db, &place, &contact_id, &course_key).await?;
        out.push(progress_out(&outline, &states, &progress, completed_at));
    }
    Ok(json!({ "contactId": contact_id, "courses": out }))
}

async fn lesson(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    member_part(db, &place, "courses").await?;
    let contact_id = member_here(&ctx, db, &place).await?;
    let OpenedLesson { lesson: row, course, progress, .. } = open_lesson(&ctx, db, &place, &contact_id, input["id"].as_str().unwrap_or("")).await?;
    let d = lesson_data(&row);
    let page_row = match d["pageId"].as_str() {
        None => None,
        Some(id) => find_object(db, &place, "page", id, Find::default()).await?,
    };
    let page = match page_row.filter(|p| p.status == "published") {
        Some(p) => published_page_link(&ctx, &p).await?,
        None => None,
    };
    let mut files = Vec::new();
    for file_id in d["fileIds"].as_array().cloned().unwrap_or_default() {
        let Some(f) = ctx.tools().call("media.files.get", json!({ "id": file_id })).await?.data().cloned() else { continue };
        if f.get("deletedAt").is_some_and(madops_base::js::truthy) {
            continue;
        }
        files.push(json!({ "id": f["id"], "name": f["name"], "contentType": f["contentType"], "url": f["link"]["url"], "expiresAt": f["link"]["expiresAt"] }));
    }
    let quiz = if d["quiz"].is_null() {
        Value::Null
    } else {
        let questions: Vec<Value> = d["quiz"]["questions"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(plain_question)
            .map(|q| json!({ "id": q.id, "text": q.text, "choices": q.choices, "multiple": q.multiple }))
            .collect();
        json!({ "questions": questions, "passPercent": d["quiz"]["passPercent"], "retakes": d["quiz"]["retakes"] })
    };
    let kind = d["kind"].as_str().unwrap_or("");
    let attempt = if kind == "quiz" || kind == "assignment" || !d["quiz"].is_null() || !d["assignment"].is_null() { latest_attempt(db, &place, &contact_id, &row.id).await? } else { Value::Null };
    Ok(json!({
        "id": row.id,
        "courseId": course.id,
        "name": row.name,
        "kind": d["kind"],
        "body": d["body"],
        "videoId": d["videoId"],
        "fileIds": d["fileIds"],
        "pageId": d["pageId"],
        "quiz": quiz,
        "assignment": d["assignment"],
        "completedAt": iso_value(progress.completed.get(&row.id).copied()),
        "comments": course_data(&course)["comments"],
        "attempt": attempt,
        "page": page,
        "files": files,
    }))
}

async fn start(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    member_part(db, &place, "courses").await?;
    let contact_id = held_member_here(&ctx, db, &place, &[]).await?;
    let OpenedLesson { lesson, outline, .. } = open_lesson(&ctx, db, &place, &contact_id, input["lessonId"].as_str().unwrap_or("")).await?;
    let started = start_lesson(&ctx, db, &place, &contact_id, &lesson_place(&lesson, &outline)).await?;
    let out = json!({ "lessonId": lesson.id, "courseId": outline.course.id, "startedAt": iso_value(started.row.as_ref().and_then(|r| r.started_at)) });
    Ok(if started.started { out } else { kept(&ctx, out) })
}

async fn plan(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let record_id = input.get("recordId").and_then(Value::as_str);
    let Some(contact_id) = record_id.filter(|_| input["recordKind"] == "contact") else { return Ok(kept(&ctx, json!({ "courses": 0 }))) };
    if !is_member(member_row(db, &place, contact_id, false).await?.as_ref()) {
        return Ok(kept(&ctx, json!({ "courses": 0 })));
    }
    let courses: Vec<String> = opened_for(db, &place, contact_id, ctx.now()).await?.items.get("course").map(|s| s.iter().cloned().collect()).unwrap_or_default();
    for course_id in &courses {
        plan_next_opening(&ctx, db, &place, contact_id, course_id).await?;
    }
    Ok(kept(&ctx, json!({ "courses": courses.len() })))
}

async fn tell(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nothing = |skipped: &str| Ok(kept(&ctx, json!({ "sent": false, "lessons": 0, "skipped": skipped })));
    let event_id = input["eventId"].as_str().unwrap_or("").to_owned();
    if !take_due(db, &event_id).await? {
        return nothing("Not due, or taken already.");
    }
    let course_id = input["data"].get("courseId").and_then(Value::as_str);
    let planned_at = input["data"].get("plannedAt").and_then(Value::as_str).and_then(madops_base::js::date_parse);
    let contact_id = input.get("recordId").and_then(Value::as_str);
    let (Some(contact_id), Some(course_id), Some(planned_at)) = (contact_id.filter(|_| input["recordKind"] == "contact"), course_id, planned_at) else {
        return nothing("The event names no Member and course.");
    };
    hold_records(db, &place, &[contact_id.to_owned()]).await?;
    if !is_member(member_row(db, &place, contact_id, false).await?.as_ref()) {
        return nothing("They are no longer a Member.");
    }
    let Ok(portal) = member_part(db, &place, "courses").await else { return nothing("The portal shows no courses.") };
    let Ok(reached) = course_for_member(&ctx, db, &place, contact_id, course_id).await else { return nothing("They no longer hold the course.") };
    let since = opened_for(db, &place, contact_id, ctx.now()).await?.since.get(course_id).copied();
    let before = lesson_states(&reached.outline, &reached.progress, planned_at, since);
    let opened: Vec<&ObjectRow> = reached.outline.lessons.iter().filter(|l| reached.states.get(&l.id).is_some_and(|s| s.open) && !before.get(&l.id).is_some_and(|s| s.open)).collect();
    plan_next_opening(&ctx, db, &place, contact_id, course_id).await?;
    if opened.is_empty() {
        return nothing("No lesson opened since.");
    }
    let reach = standard_values(db, &place, "contact", &[contact_id.to_owned()], &["email".to_owned()], false).await?;
    let email = reach.get(contact_id).and_then(|r| r.get("email")).and_then(Value::as_str).unwrap_or("");
    if email.is_empty() {
        return nothing("They have no email.");
    }
    let name = business_name(&ctx, &portal).await?;
    let url = portal_url(&ctx, &portal).await?.unwrap_or_default();
    let base = url.strip_suffix('/').unwrap_or(&url);
    let list = opened.iter().map(|l| format!("- {}", l.name)).collect::<Vec<_>>().join("\n");
    let body = format!("New in \"{}\" from {name}:\n\n{list}\n\nStart learning: {base}", reached.course.name);
    let subject = if opened.len() == 1 { format!("New lesson: {}", opened[0].name) } else { format!("{} new lessons in {}", opened.len(), reached.course.name) };
    let sent = ctx
        .tools()
        .call_with(
            "conversations.send",
            json!({ "contactId": contact_id, "channel": "email", "subject": subject, "body": body, "purpose": LESSONS_PURPOSE, "system": portal_action(base, "Start learning") }),
            NestedCallOptions { key: Some(format!("lessons-opened-{event_id}")), ..NestedCallOptions::default() },
        )
        .await?;
    match sent.into_result() {
        Ok(_) => Ok(json!({ "sent": true, "lessons": opened.len(), "skipped": null })),
        Err(error) => Ok(json!({ "sent": false, "lessons": opened.len(), "skipped": error.message })),
    }
}

fn permission(action: RoleAction) -> Permission {
    Permission { module: MEMBERSHIPS, action }
}

pub fn tools() -> Vec<Tool> {
    let update_tool = record_tool(Tool {
        name: "memberships.progress.update",
        title: "Mark a lesson complete",
        description: "A Member marks a lesson complete (or not), saves where they stopped in its video, or has it completed when the video ends. Only a lesson their entitlements and the course's schedule open; a lesson never started is started by it (as memberships.lessons.start does), and a course's last lesson completes the course, which raises its one event. Answers the next open lesson when the course moves on by itself.",
        input: z::object([("lessonId", ID.clone()), ("completed", z::boolean().optional()), ("positionSeconds", z::number().int().min(0).max(1_000_000).optional()), ("videoEnded", z::boolean().optional())]),
        output: z::object([
            ("lessonId", ID.clone()),
            ("completed", z::boolean()),
            ("courseCompleted", z::boolean()),
            ("progress", z::object([("completed", z::number().int()), ("lessons", z::number().int())])),
            ("nextLessonId", ID.clone().nullable()),
        ]),
        tables: vec!["membership_progress", "membership_completions", "membership_certificates"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        principals: MEMBER.to_vec(),
        includes: vec!["contacts.get"],
        copy: member_data(),
        examples: vec![json!({ "lessonId": EXAMPLE_ID, "completed": true }), json!({ "lessonId": EXAMPLE_ID, "videoEnded": true })],
        handler: handler(update),
        ..Tool::default()
    });
    let get_tool = record_tool(Tool {
        name: "memberships.progress.get",
        title: "Read course progress",
        description: "Course progress: a Member's own for a course they hold (each lesson open or locked, with when it opens, and completed or not), or, for staff, one Member's progress on every course they hold or one course (contactId), as it shows on their Contact.",
        input: z::object([("courseId", ID.clone().optional()), ("contactId", ID.clone().optional())]),
        output: z::object([("contactId", ID.clone()), ("courses", z::array(course_progress_schema()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        principals: [PRINCIPALS.as_slice(), &[PrincipalKind::Member]].concat(),
        copy: member_data(),
        examples: vec![json!({ "courseId": EXAMPLE_ID }), json!({ "contactId": EXAMPLE_ID })],
        handler: handler(get),
        ..Tool::default()
    });
    let lesson_tool = record_tool(Tool {
        name: "memberships.lessons.get",
        title: "Open a lesson",
        description: "A lesson as a Member opens it: its text, files and page (each with a short-lived link), video and quiz questions (never the answers), with their own latest attempt and its review, only while their entitlement and the course's schedule open it. A locked lesson is refused, saying when it opens; its content and media links are never given out.",
        input: z::object([("id", ID.clone())]),
        output: z::object([
            ("id", ID.clone()),
            ("courseId", ID.clone()),
            ("name", z::string()),
            ("kind", z::enumeration(&LESSON_KINDS)),
            ("body", z::string()),
            ("videoId", ID.clone().nullable()),
            ("fileIds", z::array(ID.clone())),
            ("pageId", ID.clone().nullable()),
            (
                "quiz",
                z::object([
                    ("questions", z::array(z::object([("id", z::string()), ("text", z::string()), ("choices", z::array(z::string())), ("multiple", z::boolean())]))),
                    ("passPercent", z::number().int()),
                    ("retakes", z::number().int()),
                ])
                .nullable(),
            ),
            ("assignment", z::object([("instructions", z::string())]).nullable()),
            ("completedAt", instant().nullable()),
            ("comments", z::boolean()),
            ("attempt", latest_attempt_schema().nullable()),
            ("page", z::object([("url", z::string()), ("expiresAt", instant())]).nullable()),
            ("files", z::array(z::object([("id", ID.clone()), ("name", z::string()), ("contentType", z::string()), ("url", z::string()), ("expiresAt", instant())]))),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        principals: MEMBER.to_vec(),
        copy: member_data(),
        includes: vec![PAGE_LINK, "media.files.get"],
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(lesson),
        ..Tool::default()
    });
    let start_tool = record_tool(Tool {
        name: "memberships.lessons.start",
        title: "Start a lesson",
        description: "A Member starts a lesson as they open it (the portal calls it when the lesson's page opens): its first start is kept on their progress and raises memberships.lesson.started, with memberships.module.started and memberships.course.started when it is the first lesson they start in its module or course, each once. Only a lesson their entitlements and the course's schedule open. A lesson started already (or completed) is kept as it is; a start is never taken back.",
        input: z::object([("lessonId", ID.clone())]),
        output: z::object([("lessonId", ID.clone()), ("courseId", ID.clone()), ("startedAt", instant().nullable())]),
        tables: vec!["membership_progress"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A lesson started stays started, as a completed course stays completed."),
        permission: permission(RoleAction::Edit),
        principals: MEMBER.to_vec(),
        copy: member_data(),
        examples: vec![json!({ "lessonId": EXAMPLE_ID })],
        handler: handler(start),
        ..Tool::default()
    });
    let plan_tool = record_tool(Tool {
        name: "memberships.lessons.plan",
        title: "Plan the emails for a Member's lessons that open later",
        description: "The platform's own job: once a Member is granted an Offer, plans for each course it opens the next moment a lesson opens for them on a date or some days after their access began, when memberships.lessons.tell emails them.",
        input: event_job_input(),
        output: z::object([("courses", z::number().int())]),
        tables: vec!["engine.scheduled_event"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A plan is replaced by the next; nothing to put back."),
        principals: vec![PrincipalKind::System],
        permission: permission(RoleAction::View),
        copy: member_data(),
        on_events: vec![ENTITLEMENT_GRANTED],
        examples: vec![json!({ "eventId": EXAMPLE_ID, "type": ENTITLEMENT_GRANTED, "recordKind": "contact", "recordId": EXAMPLE_ID })],
        handler: handler(plan),
        ..Tool::default()
    });
    let tell_tool = record_tool(Tool {
        name: LESSONS_TELL_TOOL,
        title: "Tell a Member lessons opened",
        description: "The platform's own job, when lessons of a course open for a Member on a date or some days after their access began: emails them which lessons are open now, with a link to their portal, in its own informational category (portal lessons) they can turn off, then plans the next opening. A Member who lost the course or left the portal gets none.",
        input: due_event(),
        output: z::object([("sent", z::boolean()), ("lessons", z::number().int()), ("skipped", z::string().nullable())]),
        tables: vec!["messages", "engine.scheduled_event"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A message sent cannot be taken back."),
        principals: vec![PrincipalKind::System],
        permission: permission(RoleAction::View),
        copy: member_data(),
        platform_calls: [&["conversations.send"], PORTAL_URL_CALLS.as_slice()].concat(),
        examples: vec![json!({
            "eventId": EXAMPLE_ID,
            "type": LESSONS_OPENING,
            "recordKind": "contact",
            "recordId": EXAMPLE_ID,
            "data": { "courseId": EXAMPLE_ID, "plannedAt": "2026-11-09T09:00:00.000Z" },
            "activityId": null,
            "occurredAt": "2026-11-16T09:00:00.000Z"
        })],
        handler: handler(tell),
        ..Tool::default()
    });
    vec![update_tool, get_tool, lesson_tool, start_tool, plan_tool, tell_tool]
}
